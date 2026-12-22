package provider

import (
	"fmt"
	"strings"
)

// Reference is the data source's reference, for the documentation, written
// from the provider's own table: what it refuses, then every name of the
// cluster file with its kind and its words, in the file's own order.
func Reference() string {
	var b strings.Builder
	b.WriteString(refuses)
	b.WriteString("## Reference\n\n")
	b.WriteString("Every name the cluster file takes, in the file's own order. Each argument is written as HCL exactly as the file writes it in TOML: a table is an object, a list of tables a list of objects, and a table of things by name an object by name. A name not listed here is refused, as is a value that is not of its kind or not one of its words.\n\n")
	b.WriteString("Terraform's own conversions hold: a number or true or false is taken where a text is, and a text that is a number, or `\"true\"` or `\"false\"`, where a number or true or false is. A number given for a size or for overcommit is rendered as a number.\n")
	for _, f := range clusterFile.fields {
		referenceSection(&b, f, f.name)
	}
	return b.String()
}

func referenceSection(b *strings.Builder, s *setting, place string) {
	fmt.Fprintf(b, "\n### `%s`\n\n", place)
	if s.doc != "" {
		fmt.Fprintf(b, "%s %s.", s.doc, upperFirst(kindWords(s)))
		if s.sensitive {
			b.WriteString(" Sensitive as a whole.")
		}
		b.WriteString("\n\n")
	}
	for _, f := range s.fields {
		fmt.Fprintf(b, "- `%s` (%s", f.name, kindWords(f))
		if f.sensitive {
			b.WriteString(", sensitive")
		}
		fmt.Fprintf(b, "): %s\n", f.doc)
	}
	if len(s.forms) > 0 {
		b.WriteString("\nIt is one of these, and names nothing of another:\n\n")
		for _, form := range s.forms {
			by := ""
			if form.word != "" {
				by = fmt.Sprintf(" (`%s = %q`)", s.kindIs, form.word)
			}
			fmt.Fprintf(b, "- %s%s: %s\n", upperFirst(form.called), by, code(form.names))
		}
	}
	for _, f := range s.fields {
		switch f.kind {
		case kTable:
			referenceSection(b, f, place+"."+f.name)
		case kTables:
			referenceSection(b, f, place+"."+f.name+"[*]")
		case kTablesByName:
			referenceSection(b, f, place+"."+f.name+".<name>")
		case kVariable:
			referenceSection(b, &setting{doc: "A variable that comes from a secret.", kind: kTable, fields: secretReference.fields}, place+"."+f.name+".<name>")
		}
	}
}

func kindWords(s *setting) string {
	switch s.kind {
	case kText:
		return "text"
	case kAddress:
		return "IP address"
	case kAddressV4:
		return "IPv4 address"
	case kSocket:
		return "address and port, such as `192.0.2.10:7400`"
	case kWhole:
		return wholeWords(s)
	case kFraction:
		return "number"
	case kYesNo:
		return "true or false"
	case kSize:
		return "size: a whole number of bytes, or one followed by B, K, KiB, M, MiB, G, GiB, T or TiB, such as `\"64GiB\"`"
	case kOvercommit:
		return "a number no less than 1, or `\"disabled\"`"
	case kWord:
		return "one of " + quotedCode(s.words)
	case kTexts:
		return "list of texts"
	case kWords:
		return "list, each one of " + quotedCode(s.words)
	case kSockets:
		return "list of addresses and ports"
	case kWholes:
		return "list, each a " + wholeWords(s)
	case kTextsByName:
		return "object of texts by name"
	case kTable:
		return "object"
	case kTables:
		return "list of objects"
	case kTablesByName:
		return "object of objects by name"
	case kVariable:
		return "object by name, each a text or an object of `store` and `name`"
	case kAnything:
		return "any value"
	}
	return ""
}

func wholeWords(s *setting) string {
	if s.most == most {
		if s.least == -most-1 {
			return "whole number"
		}
		return fmt.Sprintf("whole number, no less than %d", s.least)
	}
	return fmt.Sprintf("whole number from %d to %d", s.least, s.most)
}

func upperFirst(s string) string {
	if s == "" || strings.HasPrefix(s, "`") {
		return s
	}
	return strings.ToUpper(s[:1]) + s[1:]
}

func code(names []string) string {
	out := make([]string, len(names))
	for i, n := range names {
		out[i] = "`" + n + "`"
	}
	return strings.Join(out, ", ")
}

func quotedCode(words []string) string {
	out := make([]string, len(words))
	for i, w := range words {
		out[i] = fmt.Sprintf("`%q`", w)
	}
	return strings.Join(out, ", ")
}

const refuses = `## What it refuses

When the stack is planned, it refuses, naming the setting by its place:

- a name the cluster file does not have;
- a value that is not of its setting's kind (a text, a number, true or false, a list, an object), not an address, an address and a port or a size where the setting takes one, or none of its setting's words;
- a set where a list is taken, since a set's order is Terraform's and not the stack's: give a list, or ` + "`tolist(...)`" + `;
- a number a cluster file cannot carry: a whole number past 64 bits, signed, or an infinite one, in ` + "`config`" + ` as anywhere else;
- a table that names the settings of two of its forms, such as a pool with both ` + "`nguid` and `file`" + `;
- a node without a name, and two nodes of one name;
- control nodes that are not one, three or five.

A setting whose value the stack knows only once it has made something is judged when it is known, and ` + "`rendered`" + ` is unknown until then. Everything else about a cluster file is the installer's to judge when it runs. No refusal quotes the value of a setting that may hold a secret.

`
