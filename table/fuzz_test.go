// SPDX-License-Identifier: MIT OR Apache-2.0

package table_test

// Native Go fuzz targets. They call only the exported API and check
// properties that the Tabular Exchange Standard or this package's
// documentation states. The Rust targets in fuzz/ have the same names, the
// same input layouts and the same properties; fuzz/README.md describes them.
//
//   - FuzzValues: an accepted value's canonical text is the text it was read
//     from; a decimal keeps its declared scale and precision; the binary64
//     facts of an exact number are finite and carry its sign.
//   - FuzzQuantize: the result has the target scale and is the value the
//     rounding mode selects; the change flags are right; overflow is refused
//     exactly when the result has too many digits.
//   - FuzzDocuments: every refusal is a rule the standard registers; an
//     accepted schema has unique column identifiers and plans with a policy
//     that quantizes nothing.
//   - FuzzRows: rows are numbered from zero, have one value per column, keep
//     null out of columns that refuse it, hold canonical values of the
//     declared type at the planned scale, and flag changes only where the
//     plan quantizes; a refusal is registered and located at the row that
//     was not returned.
//
// Each target also gives an outcome: a one-line summary of what the package
// did with the input, which the Rust/Go differential compares
// (TestFuzzOutcomes, scripts/fuzz-differential.sh).
//
// Seeds are the files under fuzz/seeds/<target>/, derived from the vendored
// vectors by scripts/fuzz-seeds.py, and fuzz/regressions/<target>/. make
// fuzz-replay runs them as ordinary tests; make test-go skips them.

import (
	"bufio"
	"bytes"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math"
	"math/big"
	"os"
	"path/filepath"
	rtmetrics "runtime/metrics"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"
	"unicode/utf8"

	"github.com/fulmenhq/tableprims/table"
)

// fuzzMaxLine is the line limit of the rows target, small enough that the
// limit can be reached. The policies of the rows target set the same limit.
const fuzzMaxLine = 4096

// fuzzRounding is the order in which a selector byte names a rounding mode:
// the order of the standard's rounding_modes.
var fuzzRounding = [...]table.RoundingMode{
	table.HalfEven, table.HalfAwayFromZero, table.TowardZero, table.TowardPositive, table.TowardNegative,
}

// The schemas and policies the targets embed. fuzz/src/lib.rs holds the same
// text.
const (
	// fuzzAllTypes is the all-types table-schema fixture of the standard.
	fuzzAllTypes = `{"format":"tabular-exchange.schema/0","columns":[` +
		`{"id":"invoice","label":"Invoice","type":"string","nullable":false},` +
		`{"id":"qty","label":"Qty","type":"integer","nullable":false},` +
		`{"id":"amount","label":"Amount","type":"decimal","precision":12,"scale":4,"nullable":true},` +
		`{"id":"paid","label":"Paid","type":"boolean","nullable":true},` +
		`{"id":"day","label":"","type":"date","nullable":true},` +
		`{"id":"seen","label":"Seen","type":"local-timestamp","fraction":3,"nullable":true},` +
		`{"id":"sent","label":"Seen","type":"offset-timestamp","fraction":0,"nullable":true}]}`
	// fuzzRowsSchema and fuzzRowsAltSchema are the two schemas of the
	// standard's row vectors.
	fuzzRowsSchema = `{"format":"tabular-exchange.schema/0","columns":[` +
		`{"id":"id","label":"Id","type":"string","nullable":false},` +
		`{"id":"qty","label":"Qty","type":"integer","nullable":true}]}`
	fuzzRowsAltSchema = `{"format":"tabular-exchange.schema/0","columns":[` +
		`{"id":"seen","label":"Seen","type":"local-timestamp","fraction":0,"nullable":false},` +
		`{"id":"sent","label":"Sent","type":"offset-timestamp","fraction":0,"nullable":true}]}`
	// fuzzQuantizeSchema has a decimal column for each rounding mode, one
	// that can overflow when padded and one whose scale is lowered to zero.
	fuzzQuantizeSchema = `{"format":"tabular-exchange.schema/0","columns":[` +
		`{"id":"a","label":"A","type":"decimal","precision":10,"scale":4,"nullable":true},` +
		`{"id":"b","label":"B","type":"decimal","precision":38,"scale":0,"nullable":false},` +
		`{"id":"c","label":"C","type":"decimal","precision":5,"scale":3,"nullable":false},` +
		`{"id":"d","label":"D","type":"decimal","precision":3,"scale":0,"nullable":true},` +
		`{"id":"e","label":"E","type":"decimal","precision":6,"scale":6,"nullable":false}]}`
	fuzzBasePolicy = `{"format":"tabular-exchange.policy/0","exact_numbers":"text-always",` +
		`"extensions":{"tableprims":{"sheet":"Data","limits":{"max_line_bytes":4096}}}}`
	fuzzQuantizePolicy = `{"format":"tabular-exchange.policy/0","exact_numbers":"text-always","quantize":[` +
		`{"column":"a","scale":2,"rounding":"half-even"},` +
		`{"column":"b","scale":0,"rounding":"half-away-from-zero"},` +
		`{"column":"c","scale":1,"rounding":"toward-negative"},` +
		`{"column":"d","scale":2,"rounding":"toward-zero"},` +
		`{"column":"e","scale":0,"rounding":"toward-positive"}],` +
		`"extensions":{"tableprims":{"sheet":"Data","limits":{"max_line_bytes":4096}}}}`
)

// fuzzQuantizeTargets is what fuzzQuantizePolicy asks for, column by column,
// written out here so that the plan the package builds from the policy is
// checked, not trusted.
var fuzzQuantizeTargets = map[string]struct {
	scale int
	mode  table.RoundingMode
}{
	"a": {2, table.HalfEven},
	"b": {0, table.HalfAwayFromZero},
	"c": {1, table.TowardNegative},
	"d": {2, table.TowardZero},
	"e": {0, table.TowardPositive},
}

// fuzzRowCases are the schema and policy a rows input's selector byte names.
var fuzzRowCases = [...][2]string{
	{fuzzRowsSchema, fuzzBasePolicy},
	{fuzzRowsAltSchema, fuzzBasePolicy},
	{fuzzAllTypes, fuzzBasePolicy},
	{fuzzQuantizeSchema, fuzzQuantizePolicy},
}

// fuzzRules maps each rule the standard registers to its category, read
// from the vendored contract.
var fuzzRules = sync.OnceValues(func() (map[string]string, error) {
	content, err := os.ReadFile(fromSlash(data(), "contract.json"))
	if err != nil {
		return nil, err
	}
	var contract struct {
		Rules []struct{ Rule, Category string } `json:"rules"`
	}
	if err := json.Unmarshal(content, &contract); err != nil {
		return nil, err
	}
	rules := make(map[string]string, len(contract.Rules))
	for _, r := range contract.Rules {
		rules[r.Rule] = r.Category
	}
	return rules, nil
})

// registered returns "" when err is a refusal whose rule the standard
// registers under its category, and otherwise what is wrong with it.
func registered(err error) string {
	var refusal *table.Refusal
	if !errors.As(err, &refusal) {
		return "error is not a refusal"
	}
	rules, loadErr := fuzzRules()
	if loadErr != nil {
		return "contract rules unreadable"
	}
	category, ok := rules[refusal.Rule()]
	if !ok {
		return "refusal rule is not registered"
	}
	if category != refusal.Category() {
		return "refusal category differs from the registered one"
	}
	return ""
}

// A case runs one input and returns its outcome, and a property failure or
// "". A failure text never contains input bytes.
type fuzzCase func(data []byte) (outcome, failure string)

var fuzzTargets = map[string]fuzzCase{
	"values":    valuesCase,
	"quantize":  quantizeCase,
	"documents": documentsCase,
	"rows":      rowsCase,
}

// --- values ---------------------------------------------------------------

// valuesCase: byte 0 picks the kind (integer, decimal, date,
// local-timestamp, offset-timestamp), byte 1 the precision less one, byte 2
// the scale or the fraction digits; the rest is the text.
func valuesCase(data []byte) (string, string) {
	if len(data) < 3 {
		return "short", ""
	}
	kind, precision := int(data[0])%5, 1+int(data[1])%38
	text := string(data[3:])
	if !utf8.ValidString(text) {
		return "skip", ""
	}
	var v interface{ String() string }
	var err error
	switch kind {
	case 0:
		v, err = table.ParseInteger(text)
	case 1:
		t, typeErr := table.NewDecimalType(precision, int(data[2])%(precision+1))
		if typeErr != nil {
			return "", "decimal type in bounds refused"
		}
		var d table.Decimal
		if d, err = table.ParseDecimal(text, t); err == nil {
			if d.Scale() != t.Scale() {
				return "", "decimal scale differs from the declared scale"
			}
			if d.SignificantDigits() > t.Precision() {
				return "", "decimal has more digits than the declared precision"
			}
		}
		v = d
	case 2:
		v, err = table.ParseDate(text)
	default:
		f, fracErr := table.NewFractionPrecision(int(data[2]) % 10)
		if fracErr != nil {
			return "", "fraction precision in bounds refused"
		}
		if kind == 3 {
			v, err = table.ParseLocalTimestamp(text, f)
		} else {
			var ts table.OffsetTimestamp
			if ts, err = table.ParseOffsetTimestamp(text, f); err == nil {
				if m := ts.Offset().Minutes(); m < -1439 || m > 1439 {
					return "", "offset outside the bounds"
				}
			}
			v = ts
		}
	}
	if err != nil {
		if problem := registered(err); problem != "" {
			return "", problem
		}
		return "refuse", ""
	}
	if v.String() != text {
		return "", "accepted text is not its canonical text"
	}
	var b table.Binary64
	switch n := v.(type) {
	case table.Integer:
		b = n.Binary64()
		if problem := binary64Problem(b, n.Sign()); problem != "" {
			return "", problem
		}
	case table.Decimal:
		b = n.Binary64()
		if problem := binary64Problem(b, n.Sign()); problem != "" {
			return "", problem
		}
	default:
		return "accept|" + text, ""
	}
	return fmt.Sprintf("accept|%s|%016x|%s|%s", text, math.Float64bits(b.Value()),
		bit(b.Exact()), bit(b.RoundTrips())), ""
}

func binary64Problem(b table.Binary64, sign int) string {
	value := b.Value()
	switch {
	case math.IsInf(value, 0) || math.IsNaN(value):
		return "binary64 value is not finite"
	case sign == 0 && math.Float64bits(value) != 0:
		return "binary64 of zero is not positive zero"
	case sign > 0 && value <= 0, sign < 0 && value >= 0:
		return "binary64 value has the wrong sign"
	}
	return ""
}

func bit(b bool) string {
	if b {
		return "1"
	}
	return "0"
}

// --- quantize -------------------------------------------------------------

// quantizeCase: byte 0 is the precision less one, byte 1 the declared
// scale, byte 2 the target scale, byte 3 the rounding mode; the rest is the
// text. The expected result is computed here from the truncated quotient
// and the remainder, independently of the package's rounding.
func quantizeCase(data []byte) (string, string) {
	if len(data) < 4 {
		return "short", ""
	}
	precision := 1 + int(data[0])%38
	scale, target := int(data[1])%(precision+1), int(data[2])%(precision+1)
	mode := fuzzRounding[int(data[3])%len(fuzzRounding)]
	text := string(data[4:])
	if !utf8.ValidString(text) {
		return "skip", ""
	}
	declared, err1 := table.NewDecimalType(precision, scale)
	wanted, err2 := table.NewDecimalType(precision, target)
	if err1 != nil || err2 != nil {
		return "", "decimal type in bounds refused"
	}
	d, err := table.ParseDecimal(text, declared)
	if err != nil {
		if problem := registered(err); problem != "" {
			return "", problem
		}
		return "refuse-parse", ""
	}
	expected, changed := roundOracle(d.Coefficient(), scale, target, mode)
	overflows := digits(expected) > precision
	q, err := d.Quantize(wanted, mode)
	if err != nil {
		if problem := registered(err); problem != "" {
			return "", problem
		}
		var refusal *table.Refusal
		errors.As(err, &refusal) // registered has checked that it is one
		if refusal.Rule() != "quantize-overflow" {
			return "", "quantize refused under a rule other than quantize-overflow"
		}
		if !overflows {
			return "", "quantize refused a result that fits the precision"
		}
		return "refuse-quantize", ""
	}
	switch {
	case overflows:
		return "", "quantize accepted a result with too many digits"
	case q.Value.Scale() != target:
		return "", "result scale is not the target scale"
	case q.Value.Coefficient().Cmp(expected) != 0:
		return "", "result is not the value the rounding mode selects"
	case q.ValueChanged != changed:
		return "", "value_changed is wrong"
	case q.ScaleChanged != (scale != target):
		return "", "scale_changed is wrong"
	}
	again, err := q.Value.Quantize(wanted, mode)
	if err != nil || again.Value != q.Value || again.ValueChanged || again.ScaleChanged {
		return "", "quantizing the result again changed it"
	}
	return fmt.Sprintf("accept|%s|%s|%s", q.Value.String(), bit(q.ValueChanged), bit(q.ScaleChanged)), ""
}

// fuzzSelfTest makes the oracle report the wrong value_changed, so that a
// control can see make fuzz-replay fail (scripts/fuzz-replay.test.sh).
var fuzzSelfTest = os.Getenv("TABLEPRIMS_FUZZ_SELF_TEST") == "1"

// roundOracle returns the coefficient at the target scale that mode
// selects, and whether the value changed.
func roundOracle(c *big.Int, scale, target int, mode table.RoundingMode) (*big.Int, bool) {
	pick, changed := selectRounding(c, scale, target, mode)
	return pick, changed != fuzzSelfTest
}

func selectRounding(c *big.Int, scale, target int, mode table.RoundingMode) (*big.Int, bool) {
	if target >= scale {
		return new(big.Int).Mul(c, pow10(target-scale)), false
	}
	divisor := pow10(scale - target)
	q, r := new(big.Int).QuoRem(c, divisor, new(big.Int))
	if r.Sign() == 0 {
		return q, false
	}
	away := new(big.Int).Add(q, big.NewInt(int64(r.Sign())))
	twice := new(big.Int).Lsh(new(big.Int).Abs(r), 1)
	half := twice.Cmp(divisor) // the remainder against half the divisor
	// up says whether the mode moves away from zero.
	var up bool
	switch mode {
	case table.TowardZero:
	case table.TowardPositive:
		up = r.Sign() > 0
	case table.TowardNegative:
		up = r.Sign() < 0
	case table.HalfAwayFromZero:
		up = half >= 0
	default: // half-even
		up = half > 0 || (half == 0 && q.Bit(0) == 1)
	}
	if up {
		return away, true
	}
	return q, true
}

func pow10(n int) *big.Int { return new(big.Int).Exp(big.NewInt(10), big.NewInt(int64(n)), nil) }

// digits is the number of significant digits of |c|, zero for zero.
func digits(c *big.Int) int {
	if c.Sign() == 0 {
		return 0
	}
	return len(new(big.Int).Abs(c).String())
}

// --- documents ------------------------------------------------------------

// documentsCase: byte 0 picks a table schema (even) or a conversion policy
// (odd); the rest is the document. A policy is planned against the
// all-types schema.
func documentsCase(data []byte) (string, string) {
	if len(data) < 1 {
		return "short", ""
	}
	doc := data[1:]
	if data[0]%2 == 0 {
		s, err := table.ReadSchema(doc)
		if err != nil {
			if problem := registered(err); problem != "" {
				return "", problem
			}
			return "refuse", ""
		}
		return schemaOutcome(s)
	}
	p, err := table.ReadPolicy(doc)
	if err != nil {
		if problem := registered(err); problem != "" {
			return "", problem
		}
		return "refuse", ""
	}
	return policyOutcome(p)
}

func schemaOutcome(s *table.Schema) (string, string) {
	if s.Len() < 1 {
		return "", "accepted schema has no columns"
	}
	seen := map[string]bool{}
	cols := make([]string, 0, s.Len())
	for _, c := range s.Columns() {
		if seen[c.ID] {
			return "", "accepted schema repeats a column identifier"
		}
		seen[c.ID] = true
		cols = append(cols, fmt.Sprintf("%x,%x,%s,%s", c.ID, c.Label, typeSpelling(c.Type), bit(c.Nullable)))
	}
	base, err := table.ReadPolicy([]byte(fuzzBasePolicy))
	if err != nil {
		return "", "embedded base policy refused"
	}
	if _, err := table.NewPlan(s, base); err != nil {
		return "", "accepted schema does not plan with a policy that quantizes nothing"
	}
	return fmt.Sprintf("schema|%d|%s", s.Len(), strings.Join(cols, ";")), ""
}

func typeSpelling(t table.Type) string {
	if d, ok := t.Decimal(); ok {
		return fmt.Sprintf("decimal(%d,%d)", d.Precision(), d.Scale())
	}
	if f, ok := t.Fraction(); ok {
		return fmt.Sprintf("%s(%d)", t.Kind(), f.Digits())
	}
	return t.Kind().String()
}

func policyOutcome(p *table.Policy) (string, string) {
	sheet := "-"
	if name, ok := p.Sheet(); ok {
		sheet = hex.EncodeToString([]byte(name))
	}
	limit := func(l table.Limit) string {
		if !l.Set {
			return "-"
		}
		return strconv.FormatUint(l.Value, 10)
	}
	limits := p.Limits()
	quantize := make([]string, 0, len(p.Quantize()))
	columns := map[string]bool{}
	for _, q := range p.Quantize() {
		if columns[q.Column] {
			return "", "accepted policy quantizes a column twice"
		}
		columns[q.Column] = true
		quantize = append(quantize, fmt.Sprintf("%x,%d,%s", q.Column, q.Scale, q.Rounding))
	}
	schema, err := table.ReadSchema([]byte(fuzzAllTypes))
	if err != nil {
		return "", "embedded all-types schema refused"
	}
	plan := "plan-ok"
	if _, err := table.NewPlan(schema, p); err != nil {
		if problem := registered(err); problem != "" {
			return "", problem
		}
		plan = "plan-refuse"
	}
	return fmt.Sprintf("policy|%s|%s|%s,%s,%s|%s|%s", p.ExactNumbers(), sheet,
		limit(limits.MaxRows), limit(limits.MaxLineBytes), limit(limits.MaxEmptyRanges),
		strings.Join(quantize, ";"), plan), ""
}

// --- rows -----------------------------------------------------------------

// rowsCase: byte 0 picks the schema and policy (fuzzRowCases); the rest is
// the rows.
func rowsCase(data []byte) (string, string) {
	if len(data) < 1 {
		return "short", ""
	}
	pair := fuzzRowCases[int(data[0])%len(fuzzRowCases)]
	schema, err1 := table.ReadSchema([]byte(pair[0]))
	policy, err2 := table.ReadPolicy([]byte(pair[1]))
	if err1 != nil || err2 != nil {
		return "", "embedded schema or policy refused"
	}
	plan, err := table.NewPlan(schema, policy)
	if err != nil {
		return "", "embedded schema and policy do not plan"
	}
	if problem := planAsWritten(plan, pair[1] == fuzzQuantizePolicy); problem != "" {
		return "", problem
	}
	reader := table.NewRowReader(bytes.NewReader(data[1:]), plan, fuzzMaxLine)
	// A quantizing plan is checked against a read of the same bytes under a
	// policy that quantizes nothing, and the oracle applied to that read.
	var plain *table.RowReader
	if quantizes(plan) {
		base, err := table.ReadPolicy([]byte(fuzzBasePolicy))
		if err != nil {
			return "", "embedded base policy refused"
		}
		basePlan, err := table.NewPlan(schema, base)
		if err != nil {
			return "", "embedded schema does not plan with the base policy"
		}
		plain = table.NewRowReader(bytes.NewReader(data[1:]), basePlan, fuzzMaxLine)
	}
	var out strings.Builder
	var count uint64
	for {
		row, err := reader.Next()
		var raw table.Row
		if plain != nil && err != io.EOF {
			var rawErr error
			raw, rawErr = plain.Next()
			overflow := ruleOf(err) == "quantize-overflow"
			switch {
			case err == nil && rawErr != nil:
				return "", "an unquantized read refused a row the quantized read returned"
			case overflow && rawErr != nil:
				return "", "an unquantized read refused the row that overflowed"
			case err != nil && !overflow && rawErr == nil:
				return "", "an unquantized read returned a row the quantized read refused"
			}
		}
		if err == io.EOF {
			fmt.Fprintf(&out, "end %d", count)
			return out.String(), ""
		}
		if err != nil {
			if problem := registered(err); problem != "" {
				return "", problem
			}
			if again, againErr := reader.Next(); again.Values != nil || againErr != err {
				return "", "reader did not repeat its refusal"
			}
			var refusal *table.Refusal
			errors.As(err, &refusal)
			at, column := "-", "-"
			if r, ok := refusal.Row(); ok {
				if r != count {
					return "", "refusal is not located at the row after the last one returned"
				}
				at = strconv.FormatUint(r, 10)
			}
			if c, ok := refusal.Column(); ok {
				i, known := schema.Index(c)
				if !known {
					return "", "refusal names a column the schema does not have"
				}
				if refusal.Rule() == "quantize-overflow" {
					if problem := overflowFits(plan, i, raw); problem != "" {
						return "", problem
					}
				}
				column = hex.EncodeToString([]byte(c))
			}
			fmt.Fprintf(&out, "refuse %s %s", at, column)
			return out.String(), ""
		}
		cells, problem := rowCells(row, count, plan)
		if problem != "" {
			return "", problem
		}
		if plain != nil {
			if problem := quantizedAsOracle(row, raw, plan); problem != "" {
				return "", problem
			}
		}
		fmt.Fprintf(&out, "r%d:%s ", count, cells)
		count++
	}
}

// planAsWritten compares the plan's targets with what the policy asks for:
// fuzzQuantizeTargets for the quantize policy, nothing for the others.
func planAsWritten(plan *table.Plan, quantizePolicy bool) string {
	schema := plan.Schema()
	for i := range schema.Len() {
		column := schema.Column(i)
		target, mode, set := plan.Target(i)
		want, asked := fuzzQuantizeTargets[column.ID]
		asked = asked && quantizePolicy
		if set != asked {
			return "the plan quantizes a column the policy does not, or not one it does"
		}
		if !set {
			continue
		}
		declared, _ := column.Type.Decimal()
		if target.Scale() != want.scale || mode != want.mode || target.Precision() != declared.Precision() {
			return "the plan's target differs from the policy"
		}
	}
	return ""
}

func quantizes(plan *table.Plan) bool {
	for i := range plan.Schema().Len() {
		if _, _, set := plan.Target(i); set {
			return true
		}
	}
	return false
}

func ruleOf(err error) string {
	var refusal *table.Refusal
	if errors.As(err, &refusal) {
		return refusal.Rule()
	}
	return ""
}

// quantizedAsOracle compares each quantized cell of a row with the oracle
// applied to the same cell read without quantizing.
func quantizedAsOracle(row, raw table.Row, plan *table.Plan) string {
	for i := range plan.Schema().Len() {
		target, mode, set := plan.Target(i)
		if !set {
			continue
		}
		got, ok := row.Values[i].(table.Decimal)
		source, sourceOK := raw.Values[i].(table.Decimal)
		if !ok || !sourceOK {
			if ok != sourceOK {
				return "a quantized cell differs in kind from the unquantized one"
			}
			continue
		}
		expected, changed := roundOracle(source.Coefficient(), source.Scale(), target.Scale(), mode)
		change := row.Changes[i]
		switch {
		case got.Coefficient().Cmp(expected) != 0 || got.Scale() != target.Scale():
			return "a quantized cell is not the value the rounding mode selects"
		case (change&table.ValueChanged != 0) != changed:
			return "a quantized cell's value_changed is wrong"
		case (change&table.ScaleChanged != 0) != (source.Scale() != target.Scale()):
			return "a quantized cell's scale_changed is wrong"
		}
	}
	return ""
}

// overflowFits returns a failure when the oracle says the value of column i
// in the unquantized row fits the target precision.
func overflowFits(plan *table.Plan, i int, raw table.Row) string {
	target, mode, set := plan.Target(i)
	if !set || i >= len(raw.Values) {
		return "quantize-overflow refused a cell the plan does not quantize"
	}
	source, ok := raw.Values[i].(table.Decimal)
	if !ok {
		return "quantize-overflow refused a cell that is not a decimal"
	}
	expected, _ := roundOracle(source.Coefficient(), source.Scale(), target.Scale(), mode)
	if digits(expected) <= target.Precision() {
		return "quantize-overflow refused a value that fits the precision"
	}
	return ""
}

func rowCells(row table.Row, index uint64, plan *table.Plan) (string, string) {
	schema := plan.Schema()
	if row.Index != index {
		return "", "rows are not numbered in order from zero"
	}
	if len(row.Values) != schema.Len() {
		return "", "row does not have one value per column"
	}
	quantizes := false
	for i := range schema.Len() {
		_, _, set := plan.Target(i)
		quantizes = quantizes || set
	}
	if (row.Changes != nil) != quantizes || (row.Changes != nil && len(row.Changes) != len(row.Values)) {
		return "", "row changes do not follow the plan"
	}
	cells := make([]string, len(row.Values))
	for i, v := range row.Values {
		column := schema.Column(i)
		target, _, quantized := plan.Target(i)
		var change table.Change
		if row.Changes != nil {
			change = row.Changes[i]
		}
		cell, problem := cellOf(v, column, target, quantized, change)
		if problem != "" {
			return "", problem
		}
		cells[i] = cell
	}
	return strings.Join(cells, ","), ""
}

// cellOf checks one value against its column and spells it for the outcome.
func cellOf(v table.Value, column table.Column, target table.DecimalType, quantized bool, change table.Change) (string, string) {
	kind := column.Type.Kind()
	if _, null := v.(table.Null); null {
		if !column.Nullable {
			return "", "null in a column that does not accept it"
		}
		if change != 0 {
			return "", "a null is flagged as changed"
		}
		return "n", ""
	}
	if !quantized && change != 0 {
		return "", "a cell the plan does not quantize is flagged as changed"
	}
	var tag string
	var reparsed interface{ String() string }
	var err error
	text := v.String()
	switch value := v.(type) {
	case table.Boolean:
		tag, reparsed = "b", value
		if kind != table.KindBoolean {
			return "", "value type differs from the column type"
		}
	case table.Text:
		if kind != table.KindString {
			return "", "value type differs from the column type"
		}
		return "s" + hex.EncodeToString([]byte(value)) + changeSuffix(change), ""
	case table.Integer:
		tag = "i"
		if kind != table.KindInteger {
			return "", "value type differs from the column type"
		}
		reparsed, err = table.ParseInteger(text)
	case table.Decimal:
		tag = "d"
		declared, ok := column.Type.Decimal()
		if kind != table.KindDecimal || !ok {
			return "", "value type differs from the column type"
		}
		want := declared
		if quantized {
			want = target
			if (change&table.ScaleChanged != 0) != (declared.Scale() != target.Scale()) {
				return "", "scale_changed is wrong"
			}
		}
		reparsed, err = table.ParseDecimal(text, want)
	case table.Date:
		tag = "D"
		if kind != table.KindDate {
			return "", "value type differs from the column type"
		}
		reparsed, err = table.ParseDate(text)
	case table.LocalTimestamp:
		tag = "L"
		f, ok := column.Type.Fraction()
		if kind != table.KindLocalTimestamp || !ok {
			return "", "value type differs from the column type"
		}
		reparsed, err = table.ParseLocalTimestamp(text, f)
	case table.OffsetTimestamp:
		tag = "O"
		f, ok := column.Type.Fraction()
		if kind != table.KindOffsetTimestamp || !ok {
			return "", "value type differs from the column type"
		}
		reparsed, err = table.ParseOffsetTimestamp(text, f)
	default:
		return "", "value of an unknown type"
	}
	if err != nil || reparsed.String() != text {
		return "", "value is not canonical text of its type"
	}
	return tag + text + changeSuffix(change), ""
}

func changeSuffix(c table.Change) string {
	if c == 0 {
		return ""
	}
	return "~" + strconv.Itoa(int(c))
}

// --- harness ----------------------------------------------------------------

// Per-input assertions, as in the other *prims: each input must finish
// within TABLEPRIMS_FUZZ_TIMEOUT seconds (default 10) and leave a live heap
// of at most TABLEPRIMS_FUZZ_HEAP_MB MiB (default 2048). They are test
// assertions, not resource limits: the code under test runs until it
// returns. Failure text is "fuzz-guard: <kind>" and never includes the input.
var guardLimits = sync.OnceValues(func() (time.Duration, uint64) {
	timeout, heapMiB := 10.0, uint64(2048)
	if v, err := strconv.ParseFloat(os.Getenv("TABLEPRIMS_FUZZ_TIMEOUT"), 64); err == nil && v > 0 {
		timeout = v
	}
	if v, err := strconv.ParseUint(os.Getenv("TABLEPRIMS_FUZZ_HEAP_MB"), 10, 64); err == nil && v > 0 {
		heapMiB = v
	}
	return time.Duration(timeout * float64(time.Second)), heapMiB << 20
})

func liveHeapBytes() uint64 {
	s := []rtmetrics.Sample{{Name: "/memory/classes/heap/objects:bytes"}}
	rtmetrics.Read(s)
	if s[0].Value.Kind() != rtmetrics.KindUint64 {
		return 0
	}
	return s[0].Value.Uint64()
}

// runGuarded runs one case on its own goroutine so that a slow input is
// reported, and fails the test on a property failure, a panic, a hang or a
// live heap over the limit.
func runGuarded(t *testing.T, run fuzzCase, data []byte) {
	t.Helper()
	timeout, heapMax := guardLimits()
	type result struct {
		failure string
		panic   any
	}
	done := make(chan result, 1)
	go func() {
		var r result
		defer func() {
			r.panic = recover()
			done <- r
		}()
		_, r.failure = run(data)
	}()
	timer := time.NewTimer(timeout)
	defer timer.Stop()
	select {
	case r := <-done:
		if r.panic != nil {
			t.Fatal("fuzz-guard: panic")
		}
		if r.failure != "" {
			t.Fatal("property: " + r.failure)
		}
	case <-timer.C:
		t.Fatal("fuzz-guard: hang")
	}
	if liveHeapBytes() > heapMax {
		t.Fatal("fuzz-guard: memory")
	}
}

// fuzzSeeds returns the bytes of every file in fuzz/seeds/<target>/ and
// fuzz/regressions/<target>/, in name order.
func fuzzSeeds(tb testing.TB, target string) [][]byte {
	tb.Helper()
	var seeds [][]byte
	for _, dir := range []string{"seeds", "regressions"} {
		root := filepath.Join("..", "fuzz", dir, target)
		entries, err := os.ReadDir(root)
		if errors.Is(err, os.ErrNotExist) && dir == "regressions" {
			continue
		}
		if err != nil {
			tb.Fatalf("read %s seeds: %v", dir, err)
		}
		for _, entry := range entries {
			if !entry.Type().IsRegular() {
				continue
			}
			content, err := os.ReadFile(filepath.Join(root, entry.Name()))
			if err != nil {
				tb.Fatal(err)
			}
			seeds = append(seeds, content)
		}
	}
	if len(seeds) == 0 {
		tb.Fatalf("no seeds for %s", target)
	}
	return seeds
}

// skipUnlessReplay runs the targets only as a replay of their seeds. It
// keeps them out of make test-go, because their failure text belongs to
// make fuzz-replay, which keeps it out of public logs. It also refuses
// mutation (go test -fuzz): Go mutation is not run until a memory ceiling
// that stops the worker is in place (PDR-0003).
func skipUnlessReplay(f *testing.F) {
	if fuzzing() {
		f.Skip("Go mutation is not run; see docs/decisions/PDR-0003-fuzzing-support.md")
	}
	if os.Getenv("TABLEPRIMS_FUZZ_REPLAY") != "1" {
		f.Skip("fuzz targets run under make fuzz-replay")
	}
}

// fuzzing reports whether go test was asked to mutate.
func fuzzing() bool {
	for _, arg := range os.Args {
		if strings.HasPrefix(arg, "-test.fuzz=") {
			return true
		}
	}
	return false
}

func fuzzTarget(f *testing.F, target string) {
	skipUnlessReplay(f)
	for _, seed := range fuzzSeeds(f, target) {
		f.Add(seed)
	}
	run := fuzzTargets[target]
	f.Fuzz(func(t *testing.T, data []byte) { runGuarded(t, run, data) })
}

func FuzzValues(f *testing.F)    { fuzzTarget(f, "values") }
func FuzzQuantize(f *testing.F)  { fuzzTarget(f, "quantize") }
func FuzzDocuments(f *testing.F) { fuzzTarget(f, "documents") }
func FuzzRows(f *testing.F)      { fuzzTarget(f, "rows") }

// TestFuzzOutcomes is the Go driver of the differential. It runs only when
// TABLEPRIMS_FUZZ_OUTCOMES names a list file, each line of which is a target
// and a corpus file, separated by a tab, and writes one JSON line per input
// to TABLEPRIMS_FUZZ_OUTCOMES_OUT, which must not exist: the target, the
// path, the outcome and the property failure ("" when there is none,
// "panic" for a panic). fuzz/src/bin/outcomes.rs writes the same records
// for the Rust twin.
func TestFuzzOutcomes(t *testing.T) {
	list, out := os.Getenv("TABLEPRIMS_FUZZ_OUTCOMES"), os.Getenv("TABLEPRIMS_FUZZ_OUTCOMES_OUT")
	if list == "" || out == "" {
		t.Skip("run by scripts/fuzz-differential.sh")
	}
	content, err := os.ReadFile(list)
	if err != nil {
		t.Fatal(err)
	}
	file, err := os.OpenFile(out, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
	if err != nil {
		t.Fatal(err)
	}
	defer file.Close()
	w := bufio.NewWriter(file)
	encoder := json.NewEncoder(w)
	encoder.SetEscapeHTML(false)
	for line := range strings.Lines(string(content)) {
		target, path, ok := strings.Cut(strings.TrimSuffix(line, "\n"), "\t")
		run := fuzzTargets[target]
		if !ok || run == nil {
			t.Fatal("malformed outcome list")
		}
		input, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		outcome, failure := guardedOutcome(run, input)
		record := map[string]string{
			"target":  target,
			"path":    path,
			"outcome": outcome,
			"failure": failure,
		}
		if err := encoder.Encode(record); err != nil {
			t.Fatal(err)
		}
	}
	if err := w.Flush(); err != nil {
		t.Fatal(err)
	}
}

// guardedOutcome runs a case and turns a panic into a failure.
func guardedOutcome(run fuzzCase, data []byte) (outcome, failure string) {
	defer func() {
		if recover() != nil {
			outcome, failure = "", "panic"
		}
	}()
	return run(data)
}
