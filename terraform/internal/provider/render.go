package provider

import (
	"math/big"
	"regexp"
	"sort"
	"strconv"
	"strings"
)

// render writes the settings given as a cluster file, in the example file's
// order as far as TOML allows: in each table its own values come first and
// the tables under it after them.
func render(root *given) string {
	var b strings.Builder
	body(&b, nil, root)
	return b.String()
}

func inline(g *given) bool {
	switch g.s.kind {
	case kTable:
		return g.s.inline
	case kTables:
		return g.s.inline || len(g.items) == 0
	case kTablesByName:
		return false
	}
	return true
}

func body(b *strings.Builder, at []string, g *given) {
	for _, n := range g.named {
		if inline(n) {
			b.WriteString(bareOrQuoted(n.key))
			b.WriteString(" = ")
			b.WriteString(value(n))
			b.WriteString("\n")
		}
	}
	for _, n := range g.named {
		if inline(n) {
			continue
		}
		under := append(append([]string{}, at...), n.key)
		switch n.s.kind {
		case kTable:
			section(b, under, n)
		case kTables:
			for _, item := range n.items {
				header(b, "[["+dotted(under)+"]]")
				body(b, under, item)
			}
		case kTablesByName:
			if len(n.named) == 0 {
				header(b, "["+dotted(under)+"]")
			}
			for _, entry := range n.named {
				section(b, append(append([]string{}, under...), entry.key), entry)
			}
		}
	}
}

func section(b *strings.Builder, at []string, g *given) {
	own := len(g.named) == 0
	for _, n := range g.named {
		if inline(n) {
			own = true
		}
	}
	if own {
		header(b, "["+dotted(at)+"]")
	}
	body(b, at, g)
}

func header(b *strings.Builder, h string) {
	if b.Len() > 0 {
		b.WriteString("\n")
	}
	b.WriteString(h)
	b.WriteString("\n")
}

func dotted(keys []string) string {
	out := make([]string, len(keys))
	for i, k := range keys {
		out[i] = bareOrQuoted(k)
	}
	return strings.Join(out, ".")
}

var bare = regexp.MustCompile(`^[A-Za-z0-9_-]+$`)

func bareOrQuoted(key string) string {
	if bare.MatchString(key) {
		return key
	}
	return quoted(key)
}

func quoted(text string) string {
	var b strings.Builder
	b.WriteByte('"')
	for _, r := range text {
		switch r {
		case '"':
			b.WriteString(`\"`)
		case '\\':
			b.WriteString(`\\`)
		case '\b':
			b.WriteString(`\b`)
		case '\t':
			b.WriteString(`\t`)
		case '\n':
			b.WriteString(`\n`)
		case '\f':
			b.WriteString(`\f`)
		case '\r':
			b.WriteString(`\r`)
		default:
			if r < 0x20 || r == 0x7f {
				b.WriteString(`\u` + strings.ToUpper(strconv.FormatInt(int64(0x10000+r), 16)[1:]))
			} else {
				b.WriteRune(r)
			}
		}
	}
	b.WriteByte('"')
	return b.String()
}

func float(f float64) string {
	s := strconv.FormatFloat(f, 'g', -1, 64)
	if !strings.ContainsAny(s, ".e") {
		s += ".0"
	}
	return s
}

func wholeText(n *big.Float) string {
	i, _ := n.Int(nil)
	return i.String()
}

func value(g *given) string {
	switch g.s.kind {
	case kSize:
		if g.wasNumber {
			return g.text
		}
		return quoted(g.text)
	case kText, kAddress, kAddressV4, kSocket, kWord:
		return quoted(g.text)
	case kOvercommit:
		if times, ok := overcommitTimes(g.text); ok {
			return float(times)
		}
		return quoted(g.text)
	case kWhole:
		return wholeText(g.number)
	case kFraction:
		f, _ := g.number.Float64()
		return float(f)
	case kYesNo:
		return strconv.FormatBool(g.yes)
	case kTexts, kWords, kSockets, kWholes, kTables:
		parts := make([]string, len(g.items))
		for i, item := range g.items {
			parts[i] = value(item)
		}
		return "[" + strings.Join(parts, ", ") + "]"
	case kTable, kTextsByName, kVariable, kTablesByName:
		if len(g.named) == 0 {
			return "{}"
		}
		parts := make([]string, len(g.named))
		for i, n := range g.named {
			parts[i] = bareOrQuoted(n.key) + " = " + value(n)
		}
		return "{ " + strings.Join(parts, ", ") + " }"
	case kAnything:
		return anything(g.anything)
	}
	return ""
}

func anything(a any) string {
	switch a := a.(type) {
	case string:
		return quoted(a)
	case bool:
		return strconv.FormatBool(a)
	case *big.Float:
		if a.IsInt() {
			return wholeText(a)
		}
		f, _ := a.Float64()
		return float(f)
	case []any:
		parts := make([]string, len(a))
		for i, item := range a {
			parts[i] = anything(item)
		}
		return "[" + strings.Join(parts, ", ") + "]"
	case map[string]any:
		if len(a) == 0 {
			return "{}"
		}
		keys := make([]string, 0, len(a))
		for k := range a {
			keys = append(keys, k)
		}
		sort.Strings(keys)
		parts := make([]string, len(keys))
		for i, k := range keys {
			parts[i] = bareOrQuoted(k) + " = " + anything(a[k])
		}
		return "{ " + strings.Join(parts, ", ") + " }"
	}
	return ""
}
