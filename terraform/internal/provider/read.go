package provider

import (
	"fmt"
	"math"
	"math/big"
	"net/netip"
	"sort"
	"strconv"
	"strings"

	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-go/tftypes"
)

// What the stack gave for one setting: its value, where it is, and whether it
// is known yet.
type given struct {
	s         *setting
	place     string
	at        path.Path
	unknown   bool
	text      string
	number    *big.Float
	yes       bool
	items     []*given
	named     []*given
	key       string
	anything  any
	wasNumber bool
}

// A refusal: the setting by its place in the stack's own text, and why.
type problem struct {
	at    path.Path
	place string
	why   string
}

func (g *given) field(name string) *given {
	for _, n := range g.named {
		if n.key == name {
			return n
		}
	}
	return nil
}

func (g *given) fullyKnown() bool {
	if g == nil {
		return true
	}
	if g.unknown {
		return false
	}
	for _, i := range g.items {
		if !i.fullyKnown() {
			return false
		}
	}
	for _, n := range g.named {
		if !n.fullyKnown() {
			return false
		}
	}
	return true
}

type reader struct {
	problems []problem
}

func (r *reader) refuse(at path.Path, place, why string, args ...any) {
	r.problems = append(r.problems, problem{at: at, place: place, why: fmt.Sprintf(why, args...)})
}

// readSettings reads the data source's configuration as the cluster file's
// settings, refusing what is not a value its setting takes.
func readSettings(v tftypes.Value) (*given, []problem) {
	r := &reader{}
	root := r.read(clusterFile, v, "", path.Empty())
	if root != nil {
		r.judgeNodes(root)
	}
	return root, r.problems
}

func join(place, name string) string {
	if place == "" {
		return name
	}
	return place + "." + name
}

func quoteKey(key string) string {
	return strconv.Quote(key)
}

func (r *reader) read(s *setting, v tftypes.Value, place string, at path.Path) *given {
	if v.IsNull() {
		return nil
	}
	g := &given{s: s, place: place, at: at}
	if !v.IsKnown() {
		g.unknown = true
		return g
	}
	switch s.kind {
	case kText, kAddress, kAddressV4, kSocket, kSize, kOvercommit, kWord:
		text, ok := r.readText(s, v, place, at)
		if !ok {
			return nil
		}
		g.text = text
		g.wasNumber = v.Type().Is(tftypes.Number)
		r.judgeText(s, text, place, at)
	case kWhole, kFraction:
		n, ok := r.readNumber(s, v, place, at)
		if !ok {
			return nil
		}
		g.number = n
		r.judgeNumber(s, n, place, at)
	case kYesNo:
		yes, ok := r.readYesNo(s, v, place, at)
		if !ok {
			return nil
		}
		g.yes = yes
	case kTexts, kWords, kSockets, kWholes, kTables:
		if (s.kind == kTexts || s.kind == kWords || s.kind == kSockets) && v.Type().Is(tftypes.String) {
			var one string
			_ = v.As(&one)
			if s.sensitive {
				r.refuse(at, place, "%s is a text, and it takes a list of them", place)
			} else {
				r.refuse(at, place, "%s is a text, and it takes a list, even of one: %s = [%s]", place, s.name, strconv.Quote(one))
			}
			return nil
		}
		items, ok := r.readList(v, place, at)
		if !ok {
			return nil
		}
		element := elementOf(s)
		for i, item := range items {
			itemPlace := fmt.Sprintf("%s[%d]", place, i)
			itemAt := at.AtListIndex(i)
			if item.IsNull() {
				r.refuse(itemAt, itemPlace, "%s is null, and a list of the cluster file holds no null", itemPlace)
				continue
			}
			if one := r.read(element, item, itemPlace, itemAt); one != nil {
				g.items = append(g.items, one)
			}
		}
	case kTable:
		values, ok := r.readTable(v, place, at)
		if !ok {
			return nil
		}
		if place != "" {
			r.refuseStrangers(s, v, values, place, at)
		}
		for _, f := range s.fields {
			value, there := values[f.name]
			if !there {
				continue
			}
			if one := r.read(f, value, join(place, f.name), keyStep(v, at, f.name)); one != nil {
				one.key = f.name
				g.named = append(g.named, one)
			}
		}
		r.judgeForm(s, g)
	case kTablesByName, kTextsByName, kVariable:
		values, ok := r.readTable(v, place, at)
		if !ok {
			return nil
		}
		element := elementOf(s)
		for _, key := range sortedKeys(values) {
			keyPlace := place + "[" + quoteKey(key) + "]"
			value := values[key]
			if s.kind == kVariable {
				element = text("", "")
				if value.IsKnown() && !value.IsNull() && (value.Type().Is(tftypes.Object{}) || value.Type().Is(tftypes.Map{})) {
					element = secretReference
				}
			}
			if one := r.read(element, value, keyPlace, keyStep(v, at, key)); one != nil {
				one.key = key
				g.named = append(g.named, one)
			}
		}
	case kAnything:
		if !v.IsFullyKnown() {
			g.unknown = true
			return g
		}
		a, ok := r.readAnything(v, place, at)
		if !ok {
			return nil
		}
		g.anything = a
	}
	return g
}

// keyStep is the step into an object by an attribute's name, or into a map by
// its key, as the value the stack gave is one or the other.
func keyStep(v tftypes.Value, at path.Path, key string) path.Path {
	if v.Type().Is(tftypes.Map{}) {
		return at.AtMapKey(key)
	}
	return at.AtName(key)
}

func elementOf(s *setting) *setting {
	switch s.kind {
	case kTexts, kTextsByName:
		return &setting{name: s.name, kind: kText, sensitive: s.sensitive}
	case kWords:
		return &setting{name: s.name, kind: kWord, words: s.words}
	case kSockets:
		return &setting{name: s.name, kind: kSocket}
	case kWholes:
		return &setting{name: s.name, kind: kWhole, least: s.least, most: s.most}
	case kTables, kTablesByName:
		return &setting{name: s.name, kind: kTable, fields: s.fields, inline: s.inline, forms: s.forms, kindIs: s.kindIs}
	}
	return nil
}

func sortedKeys(values map[string]tftypes.Value) []string {
	keys := make([]string, 0, len(values))
	for k := range values {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	return keys
}

func kindOfValue(v tftypes.Value) string {
	t := v.Type()
	switch {
	case t.Is(tftypes.String):
		return "a text"
	case t.Is(tftypes.Number):
		return "a number"
	case t.Is(tftypes.Bool):
		return "true or false"
	case t.Is(tftypes.List{}), t.Is(tftypes.Tuple{}), t.Is(tftypes.Set{}):
		return "a list"
	case t.Is(tftypes.Object{}), t.Is(tftypes.Map{}):
		return "an object"
	}
	return "a value of no kind the cluster file has"
}

// readText takes a text, and a number or true or false where a text is
// taken, as Terraform converts them.
func (r *reader) readText(s *setting, v tftypes.Value, place string, at path.Path) (string, bool) {
	t := v.Type()
	switch {
	case t.Is(tftypes.String):
		var text string
		_ = v.As(&text)
		return text, true
	case t.Is(tftypes.Number):
		var n big.Float
		_ = v.As(&n)
		return n.Text('f', -1), true
	case t.Is(tftypes.Bool):
		var b bool
		_ = v.As(&b)
		return strconv.FormatBool(b), true
	}
	r.refuse(at, place, "%s is %s, and it takes a text", place, kindOfValue(v))
	return "", false
}

// readNumber takes a number, and a text that is one, as Terraform converts it.
func (r *reader) readNumber(s *setting, v tftypes.Value, place string, at path.Path) (*big.Float, bool) {
	t := v.Type()
	switch {
	case t.Is(tftypes.Number):
		n := new(big.Float)
		_ = v.As(n)
		return n, true
	case t.Is(tftypes.String):
		var text string
		_ = v.As(&text)
		if n, ok := new(big.Float).SetString(text); ok {
			return n, true
		}
		r.refuse(at, place, "%s is %s, which is not a number", place, shown(s, text))
		return nil, false
	}
	r.refuse(at, place, "%s is %s, and it takes a number", place, kindOfValue(v))
	return nil, false
}

// readYesNo takes true or false, and the texts "true" and "false", as
// Terraform converts them.
func (r *reader) readYesNo(s *setting, v tftypes.Value, place string, at path.Path) (bool, bool) {
	t := v.Type()
	switch {
	case t.Is(tftypes.Bool):
		var b bool
		_ = v.As(&b)
		return b, true
	case t.Is(tftypes.String):
		var text string
		_ = v.As(&text)
		if text == "true" || text == "false" {
			return text == "true", true
		}
		r.refuse(at, place, "%s is %s, and it takes true or false", place, shown(s, text))
		return false, false
	}
	r.refuse(at, place, "%s is %s, and it takes true or false", place, kindOfValue(v))
	return false, false
}

func (r *reader) readList(v tftypes.Value, place string, at path.Path) ([]tftypes.Value, bool) {
	t := v.Type()
	if t.Is(tftypes.Set{}) {
		r.refuse(at, place, "%s is a set, whose order is Terraform's own and not the stack's, and it takes a list: give it as a list, or as tolist(...)", place)
		return nil, false
	}
	if !(t.Is(tftypes.List{}) || t.Is(tftypes.Tuple{}) || t.Is(tftypes.Set{})) {
		r.refuse(at, place, "%s is %s, and it takes a list", place, kindOfValue(v))
		return nil, false
	}
	var items []tftypes.Value
	_ = v.As(&items)
	return items, true
}

func (r *reader) readTable(v tftypes.Value, place string, at path.Path) (map[string]tftypes.Value, bool) {
	t := v.Type()
	if !(t.Is(tftypes.Object{}) || t.Is(tftypes.Map{})) {
		r.refuse(at, place, "%s is %s, and it takes an object", place, kindOfValue(v))
		return nil, false
	}
	var values map[string]tftypes.Value
	_ = v.As(&values)
	return values, true
}

func (r *reader) readAnything(v tftypes.Value, place string, at path.Path) (any, bool) {
	if v.IsNull() {
		return nil, true
	}
	if !v.IsKnown() {
		return unknownValue{}, true
	}
	t := v.Type()
	switch {
	case t.Is(tftypes.String):
		var s string
		_ = v.As(&s)
		return s, true
	case t.Is(tftypes.Number):
		n := new(big.Float)
		_ = v.As(n)
		if !carried(n) {
			r.refuse(at, place, "%s is %s, a number a cluster file cannot carry: a whole number from %d to %d, or a finite number that is not whole", place, numberText(n), int64(-most-1), int64(most))
			return nil, false
		}
		return n, true
	case t.Is(tftypes.Bool):
		var b bool
		_ = v.As(&b)
		return b, true
	case t.Is(tftypes.Set{}):
		r.refuse(at, place, "%s is a set, whose order is Terraform's own and not the stack's, and a list is written in the stack's order: give it as a list, or as tolist(...)", place)
		return nil, false
	case t.Is(tftypes.List{}), t.Is(tftypes.Tuple{}):
		var items []tftypes.Value
		_ = v.As(&items)
		out := make([]any, 0, len(items))
		for i, item := range items {
			if item.IsNull() {
				r.refuse(at.AtListIndex(i), place, "%s[%d] is null, and a list of the cluster file holds no null", place, i)
				return nil, false
			}
			a, ok := r.readAnything(item, fmt.Sprintf("%s[%d]", place, i), at.AtListIndex(i))
			if !ok {
				return nil, false
			}
			out = append(out, a)
		}
		return out, true
	case t.Is(tftypes.Object{}), t.Is(tftypes.Map{}):
		var values map[string]tftypes.Value
		_ = v.As(&values)
		out := map[string]any{}
		for _, k := range sortedKeys(values) {
			if values[k].IsNull() {
				continue
			}
			a, ok := r.readAnything(values[k], place+"["+quoteKey(k)+"]", keyStep(v, at, k))
			if !ok {
				return nil, false
			}
			out[k] = a
		}
		return out, true
	}
	r.refuse(at, place, "%s is %s", place, kindOfValue(v))
	return nil, false
}

type unknownValue struct{}

func (r *reader) refuseStrangers(s *setting, v tftypes.Value, values map[string]tftypes.Value, place string, at path.Path) {
	for _, key := range sortedKeys(values) {
		if s.field(key) == nil {
			names := make([]string, len(s.fields))
			for i, f := range s.fields {
				names[i] = f.name
			}
			within := place
			if within == "" {
				within = "the data source"
			}
			r.refuse(keyStep(v, at, key), join(place, key), "%s is not a name the cluster file has: %s takes %s", join(place, key), within, strings.Join(names, ", "))
		}
	}
}

func shown(s *setting, text string) string {
	if s.sensitive {
		return "(sensitive)"
	}
	return strconv.Quote(text)
}

func (r *reader) judgeText(s *setting, text, place string, at path.Path) {
	switch s.kind {
	case kAddress:
		if a, err := netip.ParseAddr(text); err != nil || a.Zone() != "" {
			r.refuse(at, place, "%s is %s, which is not an IP address", place, shown(s, text))
		}
	case kAddressV4:
		if a, err := netip.ParseAddr(text); err != nil || !a.Is4() {
			r.refuse(at, place, "%s is %s, which is not an IPv4 address", place, shown(s, text))
		}
	case kSocket:
		if a, err := netip.ParseAddrPort(text); err != nil || a.Addr().Zone() != "" {
			r.refuse(at, place, "%s is %s, which is not an address and a port, such as 192.0.2.10:7400", place, shown(s, text))
		}
	case kSize:
		if !isSize(text) {
			r.refuse(at, place, "%s is %s, which is not a size: a whole number of bytes, or one followed by B, K, KiB, M, MiB, G, GiB, T or TiB, such as 64GiB", place, shown(s, text))
		}
	case kOvercommit:
		if _, ok := overcommitTimes(text); !ok && text != "disabled" {
			r.refuse(at, place, "%s is %s: overcommit is a number no less than 1, or \"disabled\"", place, shown(s, text))
		}
	case kWord:
		if !contains(s.words, text) {
			r.refuse(at, place, "%s is %s, which is none of its words: %s", place, shown(s, text), quotedWords(s.words))
		}
	}
}

// carried is whether TOML carries the number: a whole number that fits 64
// bits, signed, or a finite one.
func carried(n *big.Float) bool {
	if n.IsInf() {
		return false
	}
	if n.IsInt() {
		_, accuracy := n.Int64()
		return accuracy == big.Exact
	}
	f, _ := n.Float64()
	return !math.IsInf(f, 0)
}

func numberText(n *big.Float) string {
	if n.IsInt() && !n.IsInf() {
		if whole := n.Text('f', -1); len(whole) <= 40 {
			return whole
		}
	}
	return n.Text('g', 10)
}

func overcommitTimes(text string) (float64, bool) {
	f, err := strconv.ParseFloat(text, 64)
	if err != nil || math.IsInf(f, 0) || math.IsNaN(f) || f < 1 {
		return 0, false
	}
	return f, true
}

func isSize(text string) bool {
	trimmed := strings.TrimSpace(text)
	digits := strings.IndexFunc(trimmed, func(c rune) bool { return c < '0' || c > '9' })
	if digits < 0 {
		digits = len(trimmed)
	}
	number, unit := trimmed[:digits], strings.TrimSpace(trimmed[digits:])
	shift := map[string]uint{"": 0, "B": 0, "K": 10, "KiB": 10, "M": 20, "MiB": 20, "G": 30, "GiB": 30, "T": 40, "TiB": 40}
	by, ok := shift[unit]
	if !ok || number == "" {
		return false
	}
	n, err := strconv.ParseUint(number, 10, 64)
	if err != nil {
		return false
	}
	return n == 0 || n <= math.MaxUint64>>by
}

func contains(words []string, word string) bool {
	for _, w := range words {
		if w == word {
			return true
		}
	}
	return false
}

func quotedWords(words []string) string {
	q := make([]string, len(words))
	for i, w := range words {
		q[i] = strconv.Quote(w)
	}
	return strings.Join(q, ", ")
}

func (r *reader) judgeNumber(s *setting, n *big.Float, place string, at path.Path) {
	switch s.kind {
	case kWhole:
		if !n.IsInt() {
			r.refuse(at, place, "%s is %s, and it takes a whole number", place, numberText(n))
			return
		}
		if n.Cmp(big.NewFloat(float64(s.least))) < 0 || n.Cmp(new(big.Float).SetInt64(s.most)) > 0 {
			r.refuse(at, place, "%s is %s, and it takes a whole number from %d to %d", place, numberText(n), s.least, s.most)
		}
	case kFraction:
		if f, _ := n.Float64(); math.IsInf(f, 0) {
			r.refuse(at, place, "%s is %s, a number a cluster file cannot carry: a finite number no larger than %g", place, n.Text('g', 10), math.MaxFloat64)
		}
	}
}

// judgeForm refuses a table that names settings of two of its forms, or a
// setting its form does not have.
func (r *reader) judgeForm(s *setting, g *given) {
	if len(s.forms) == 0 {
		return
	}
	var chosen []form
	var by []string
	if s.kindIs != "" {
		if k := g.field(s.kindIs); k != nil && !k.unknown {
			for _, f := range s.forms {
				if f.word == k.text {
					chosen, by = []form{f}, []string{s.kindIs}
				}
			}
			if chosen == nil {
				return
			}
		}
	}
	if chosen == nil {
		for _, f := range s.forms {
			for _, name := range f.names {
				if g.field(name) != nil && onlyIn(s.forms, f, name) {
					chosen = append(chosen, f)
					by = append(by, name)
					break
				}
			}
		}
	}
	switch len(chosen) {
	case 0:
		return
	case 1:
		for _, n := range g.named {
			if !contains(chosen[0].names, n.key) {
				r.refuse(n.at, n.place, "%s says %s, so it is %s, which takes %s: %s is not one of them", g.placeOrRoot(), by[0], chosen[0].called, strings.Join(chosen[0].names, ", "), n.key)
			}
		}
	default:
		parts := make([]string, len(chosen))
		for i, f := range chosen {
			parts[i] = by[i] + " of " + f.called
		}
		r.refuse(g.at, g.place, "%s says %s: it is one of them, never two", g.place, strings.Join(parts, " and "))
	}
}

func (g *given) placeOrRoot() string { return g.place }

func onlyIn(forms []form, in form, name string) bool {
	for _, f := range forms {
		if f.called != in.called && contains(f.names, name) {
			return false
		}
	}
	return true
}

// judgeNodes refuses a node without a name, two nodes of one name, and
// control nodes that are not one, three or five.
func (r *reader) judgeNodes(root *given) {
	if root.unknown {
		return
	}
	names := map[string]string{}
	for _, kind := range []string{"control", "worker", "ingress"} {
		nodes := root.field(kind)
		if nodes == nil || nodes.unknown {
			continue
		}
		for _, node := range nodes.items {
			if node.unknown {
				continue
			}
			name := node.field("name")
			if name == nil {
				r.refuse(node.at, node.place, "%s has no name: every node has a name of its own", node.place)
				continue
			}
			if name.unknown {
				continue
			}
			if strings.TrimSpace(name.text) == "" {
				r.refuse(name.at, name.place, "%s is empty: every node has a name of its own", name.place)
				continue
			}
			if first, there := names[name.text]; there {
				r.refuse(name.at, name.place, "%s is %q, the name of %s too: no two nodes have one name", name.place, name.text, first)
				continue
			}
			names[name.text] = node.place
		}
	}
	control := root.field("control")
	switch {
	case control == nil:
		r.refuse(path.Root("control"), "control", "control is one control node, or three, or five: the settings give none")
	case control.unknown:
	default:
		count := len(control.items)
		if count != 1 && count != 3 && count != 5 {
			r.refuse(control.at, "control", "control is one control node, or three, or five: the settings give %d", count)
		}
	}
}
