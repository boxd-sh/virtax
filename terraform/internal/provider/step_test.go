package provider

import (
	"context"
	"fmt"
	"math/big"
	"os"
	"path/filepath"
	"reflect"
	"sort"
	"strings"
	"testing"

	"github.com/BurntSushi/toml"
	"github.com/hashicorp/terraform-plugin-framework/providerserver"
	"github.com/hashicorp/terraform-plugin-go/tfprotov6"
	"github.com/hashicorp/terraform-plugin-go/tftypes"
)

// strictNames fails a test on any name of the settings the provider lacks;
// a test of the provider's own refusals of untyped settings turns it off.
var strictNames = true

// The installer's own example cluster files, read where it keeps them, and
// the file that sets every name of the table.
var fixtures = []string{
	filepath.Join("..", "..", "..", "installer", "cluster.example.toml"),
	filepath.Join("..", "..", "..", "installer", "single-node.example.toml"),
	everyName,
}

var (
	everyName         = filepath.Join("testdata", "every-name.toml")
	everyNameRendered = filepath.Join("testdata", "every-name.rendered.toml")
)

func settingsType(t *testing.T) tftypes.Object {
	t.Helper()
	typ := dataSourceSchema().Type().TerraformType(context.Background())
	return typ.(tftypes.Object)
}

func readFixture(t *testing.T, name string) map[string]any {
	t.Helper()
	text, err := os.ReadFile(name)
	if err != nil {
		t.Fatal(err)
	}
	var file map[string]any
	if _, err := toml.Decode(string(text), &file); err != nil {
		t.Fatalf("%s: %v", name, err)
	}
	return file
}

// asSettings gives a cluster file's values as the data source's settings, as
// a stack would write them, and fails on any name the provider lacks.
func asSettings(t *testing.T, file map[string]any) tftypes.Value {
	t.Helper()
	return tableValue(t, clusterFile, settingsType(t), file, "")
}

func tableValue(t *testing.T, s *setting, typ tftypes.Object, values map[string]any, place string) tftypes.Value {
	t.Helper()
	attributes := map[string]tftypes.Value{}
	for name, attrType := range typ.AttributeTypes {
		attributes[name] = tftypes.NewValue(attrType, nil)
	}
	for _, key := range keysOf(values) {
		f := s.field(key)
		if f == nil {
			t.Errorf("%s: a name of the fixture that the provider lacks", join(place, key))
			continue
		}
		attributes[key] = settingValue(t, f, typ.AttributeTypes[key], values[key], join(place, key))
	}
	return tftypes.NewValue(typ, attributes)
}

func keysOf[V any](m map[string]V) []string {
	keys := make([]string, 0, len(m))
	for k := range m {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	return keys
}

func settingValue(t *testing.T, s *setting, typ tftypes.Type, v any, place string) tftypes.Value {
	t.Helper()
	if s.dynamic {
		if strictNames {
			lacking(t, s, v, place)
		}
		return untypedValue(v)
	}
	switch s.kind {
	case kText, kAddress, kAddressV4, kSocket, kSize, kOvercommit, kWord:
		return tftypes.NewValue(tftypes.String, asText(v))
	case kWhole, kFraction:
		return tftypes.NewValue(tftypes.Number, asNumber(v))
	case kYesNo:
		return tftypes.NewValue(tftypes.Bool, v.(bool))
	case kTexts, kWords, kSockets, kWholes:
		element := typ.(tftypes.List).ElementType
		var items []tftypes.Value
		for _, item := range listOf(v) {
			if element.Is(tftypes.String) {
				items = append(items, tftypes.NewValue(element, asText(item)))
			} else {
				items = append(items, tftypes.NewValue(element, asNumber(item)))
			}
		}
		return tftypes.NewValue(typ, items)
	case kTextsByName:
		m := map[string]tftypes.Value{}
		for k, item := range v.(map[string]any) {
			m[k] = tftypes.NewValue(tftypes.String, asText(item))
		}
		return tftypes.NewValue(typ, m)
	case kTable:
		return tableValue(t, s, typ.(tftypes.Object), v.(map[string]any), place)
	case kTables:
		element := typ.(tftypes.List).ElementType.(tftypes.Object)
		var items []tftypes.Value
		for i, item := range listOf(v) {
			items = append(items, tableValue(t, s, element, item.(map[string]any), fmt.Sprintf("%s[%d]", place, i)))
		}
		return tftypes.NewValue(typ, items)
	case kTablesByName:
		element := typ.(tftypes.Map).ElementType.(tftypes.Object)
		m := map[string]tftypes.Value{}
		for k, item := range v.(map[string]any) {
			m[k] = tableValue(t, s, element, item.(map[string]any), place+"["+quoteKey(k)+"]")
		}
		return tftypes.NewValue(typ, m)
	}
	t.Fatalf("%s: no value for the setting's kind", place)
	return tftypes.Value{}
}

func listOf(v any) []any {
	switch v := v.(type) {
	case []any:
		return v
	case []map[string]any:
		out := make([]any, len(v))
		for i, m := range v {
			out[i] = m
		}
		return out
	}
	return nil
}

// lacking fails on every name of a fixture's value that the provider's table
// lacks, at any depth.
func lacking(t *testing.T, s *setting, v any, place string) {
	t.Helper()
	switch s.kind {
	case kTable:
		m, _ := v.(map[string]any)
		for _, key := range keysOf(m) {
			f := s.field(key)
			if f == nil {
				t.Errorf("%s: a name of the fixture that the provider lacks", join(place, key))
				continue
			}
			lacking(t, f, m[key], join(place, key))
		}
	case kTables:
		for i, item := range listOf(v) {
			lacking(t, &setting{kind: kTable, fields: s.fields}, item, fmt.Sprintf("%s[%d]", place, i))
		}
	case kTablesByName:
		m, _ := v.(map[string]any)
		for _, key := range keysOf(m) {
			lacking(t, &setting{kind: kTable, fields: s.fields}, m[key], place+"["+quoteKey(key)+"]")
		}
	}
}

// asText is a number or a yes or no written where a text is taken, as
// Terraform converts it.
func asText(v any) string {
	switch v := v.(type) {
	case string:
		return v
	case bool:
		return fmt.Sprint(v)
	}
	return asNumber(v).Text('f', -1)
}

func asNumber(v any) *big.Float {
	switch v := v.(type) {
	case int64:
		return new(big.Float).SetInt64(v)
	case float64:
		return big.NewFloat(v)
	}
	panic(fmt.Sprintf("not a number: %#v", v))
}

func untypedValue(v any) tftypes.Value {
	switch v := v.(type) {
	case tftypes.Value:
		return v
	case string:
		return tftypes.NewValue(tftypes.String, v)
	case bool:
		return tftypes.NewValue(tftypes.Bool, v)
	case int64, float64:
		return tftypes.NewValue(tftypes.Number, asNumber(v))
	case map[string]any:
		types := map[string]tftypes.Type{}
		values := map[string]tftypes.Value{}
		for k, item := range v {
			values[k] = untypedValue(item)
			types[k] = values[k].Type()
		}
		return tftypes.NewValue(tftypes.Object{AttributeTypes: types}, values)
	}
	items := listOf(v)
	types := make([]tftypes.Type, len(items))
	values := make([]tftypes.Value, len(items))
	for i, item := range items {
		values[i] = untypedValue(item)
		types[i] = values[i].Type()
	}
	return tftypes.NewValue(tftypes.Tuple{ElementTypes: types}, values)
}

type outcome struct {
	rendered tftypes.Value
	problems []*tfprotov6.Diagnostic
}

func protocolServer(t *testing.T) tfprotov6.ProviderServer {
	t.Helper()
	server, err := providerserver.NewProtocol6WithError(New("test")())()
	if err != nil {
		t.Fatal(err)
	}
	empty, _ := tfprotov6.NewDynamicValue(tftypes.Object{}, tftypes.NewValue(tftypes.Object{}, map[string]tftypes.Value{}))
	if _, err := server.ConfigureProvider(context.Background(), &tfprotov6.ConfigureProviderRequest{Config: &empty}); err != nil {
		t.Fatal(err)
	}
	return server
}

// validateOnly is what Terraform asks at plan.
func validateOnly(t *testing.T, settings tftypes.Value) []*tfprotov6.Diagnostic {
	t.Helper()
	config, err := tfprotov6.NewDynamicValue(settingsType(t), settings)
	if err != nil {
		t.Fatal(err)
	}
	validated, err := protocolServer(t).ValidateDataResourceConfig(context.Background(), &tfprotov6.ValidateDataResourceConfigRequest{TypeName: "virtax_cluster_config", Config: &config})
	if err != nil {
		t.Fatal(err)
	}
	return validated.Diagnostics
}

// readOnly is the read Terraform asks for once every setting is known.
func readOnly(t *testing.T, settings tftypes.Value) outcome {
	t.Helper()
	typ := settingsType(t)
	config, err := tfprotov6.NewDynamicValue(typ, settings)
	if err != nil {
		t.Fatal(err)
	}
	read, err := protocolServer(t).ReadDataSource(context.Background(), &tfprotov6.ReadDataSourceRequest{TypeName: "virtax_cluster_config", Config: &config})
	if err != nil {
		t.Fatal(err)
	}
	if len(read.Diagnostics) > 0 {
		return outcome{problems: read.Diagnostics}
	}
	state, err := read.State.Unmarshal(typ)
	if err != nil {
		t.Fatal(err)
	}
	var attributes map[string]tftypes.Value
	if err := state.As(&attributes); err != nil {
		t.Fatal(err)
	}
	return outcome{rendered: attributes["rendered"]}
}

// readThroughProtocol validates and reads the data source as Terraform does,
// over the plugin protocol.
func readThroughProtocol(t *testing.T, settings tftypes.Value) outcome {
	t.Helper()
	if problems := validateOnly(t, settings); len(problems) > 0 {
		return outcome{problems: problems}
	}
	return readOnly(t, settings)
}

func renderedText(t *testing.T, o outcome) string {
	t.Helper()
	for _, d := range o.problems {
		t.Errorf("refused: %s: %s", d.Summary, d.Detail)
	}
	if t.Failed() {
		t.FailNow()
	}
	var text string
	if err := o.rendered.As(&text); err != nil {
		t.Fatal(err)
	}
	return text
}

// The step test: each example cluster file, and one that sets every name,
// given to the provider as its own settings, renders a file that holds the
// same values, value for value.
func TestRendersEachFixtureValueForValue(t *testing.T) {
	for _, name := range fixtures {
		t.Run(filepath.Base(name), func(t *testing.T) {
			file := readFixture(t, name)
			settings := asSettings(t, file)
			if t.Failed() {
				t.FailNow()
			}
			text := renderedText(t, readThroughProtocol(t, settings))
			var back map[string]any
			if _, err := toml.Decode(text, &back); err != nil {
				t.Fatalf("the rendered file is not TOML: %v\n%s", err, text)
			}
			for _, difference := range differences("", normal(file), normal(back)) {
				t.Error(difference)
			}
			again := renderedText(t, readThroughProtocol(t, asSettings(t, file)))
			if again != text {
				t.Errorf("the same settings rendered two texts")
			}
		})
	}
}

func normal(v any) any {
	switch v := v.(type) {
	case map[string]any:
		out := map[string]any{}
		for k, item := range v {
			out[k] = normal(item)
		}
		return out
	case []map[string]any, []any:
		items := listOf(v)
		out := make([]any, len(items))
		for i, item := range items {
			out[i] = normal(item)
		}
		return out
	case int64:
		f, _ := asNumber(v).Float64()
		return f
	}
	return v
}

func differences(place string, want, got any) []string {
	switch w := want.(type) {
	case map[string]any:
		g, ok := got.(map[string]any)
		if !ok {
			return []string{fmt.Sprintf("%s: rendered %#v, the fixture has a table", place, got)}
		}
		var out []string
		for _, k := range keysOf(w) {
			if _, there := g[k]; !there {
				out = append(out, fmt.Sprintf("%s: not rendered", join(place, k)))
				continue
			}
			out = append(out, differences(join(place, k), w[k], g[k])...)
		}
		for _, k := range keysOf(g) {
			if _, there := w[k]; !there {
				out = append(out, fmt.Sprintf("%s: rendered, and the fixture does not have it", join(place, k)))
			}
		}
		return out
	case []any:
		g, ok := got.([]any)
		if !ok || len(g) != len(w) {
			return []string{fmt.Sprintf("%s: rendered %#v, the fixture has %#v", place, got, want)}
		}
		var out []string
		for i := range w {
			out = append(out, differences(fmt.Sprintf("%s[%d]", place, i), w[i], g[i])...)
		}
		return out
	}
	if !reflect.DeepEqual(want, got) {
		return []string{fmt.Sprintf("%s: rendered %#v, the fixture has %#v", place, got, want)}
	}
	return nil
}

// Every name the provider has is set by the every-name fixture, in every
// place it can be.
func TestEveryNameFixtureSetsEveryName(t *testing.T) {
	have := map[string]bool{}
	namesOfFile(readFixture(t, everyName), clusterFile, "", have)
	for _, name := range namesOfSetting(clusterFile, "") {
		if !have[name] {
			t.Errorf("%s: the every-name fixture does not set it", name)
		}
	}
}

func namesOfSetting(s *setting, place string) []string {
	var out []string
	for _, f := range s.fields {
		at := join(place, f.name)
		out = append(out, at)
		switch f.kind {
		case kTable:
			out = append(out, namesOfSetting(f, at)...)
		case kTables:
			out = append(out, namesOfSetting(f, at+"[]")...)
		case kTablesByName:
			out = append(out, namesOfSetting(f, at+"[*]")...)
		}
	}
	return out
}

func namesOfFile(values map[string]any, s *setting, place string, have map[string]bool) {
	for key, v := range values {
		f := s.field(key)
		if f == nil {
			continue
		}
		at := join(place, key)
		have[at] = true
		switch f.kind {
		case kTable:
			namesOfFile(v.(map[string]any), f, at, have)
		case kTables:
			for _, item := range listOf(v) {
				namesOfFile(item.(map[string]any), f, at+"[]", have)
			}
		case kTablesByName:
			for _, item := range v.(map[string]any) {
				namesOfFile(item.(map[string]any), f, at+"[*]", have)
			}
		}
	}
}

func TestRenderedIsSensitiveAndSecretsAreToo(t *testing.T) {
	s := dataSourceSchema()
	for name, sensitive := range map[string]bool{"rendered": true, "cluster": true, "worker": true, "release": false, "control": false, "ingress": false} {
		if s.Attributes[name].IsSensitive() != sensitive {
			t.Errorf("%s is sensitive: %v, want %v", name, !sensitive, sensitive)
		}
	}
	for _, place := range []string{
		"cluster.sign_in.secret", "cluster.issuers[].key", "cluster.issuers[].account.key_id",
		"cluster.issuers[].account.key", "cluster.telemetry.headers",
		"cluster.worker.storage.pools[*].key.id", "cluster.worker.storage.pools[*].key.secret",
		"worker[].storage.pools[*].key.id", "worker[].storage.pools[*].key.secret",
	} {
		if f := settingAt(place); f == nil || !f.sensitive {
			t.Errorf("%s is not sensitive", place)
		}
	}
}

func settingAt(place string) *setting {
	s := clusterFile
	for _, part := range strings.Split(place, ".") {
		part = strings.TrimSuffix(strings.TrimSuffix(part, "[]"), "[*]")
		if s = s.field(part); s == nil {
			return nil
		}
	}
	return s
}

// What is rendered from every-name.toml is the file kept beside it, which
// the installer's tests read: VIRTAX_WRITE_RENDERED=1 writes it again.
func TestEveryNameRendersTheKeptFile(t *testing.T) {
	text := renderedText(t, readThroughProtocol(t, asSettings(t, readFixture(t, everyName))))
	if os.Getenv("VIRTAX_WRITE_RENDERED") != "" {
		if err := os.WriteFile(everyNameRendered, []byte(text), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	kept, err := os.ReadFile(everyNameRendered)
	if err != nil {
		t.Fatal(err)
	}
	if string(kept) != text {
		t.Fatalf("the provider no longer renders %s from %s: write it again with VIRTAX_WRITE_RENDERED=1 once the installer takes what is rendered", everyNameRendered, everyName)
	}
}

// The reference, written from the table, names every name of it.
func TestTheReferenceNamesEveryName(t *testing.T) {
	written := Reference()
	for _, name := range namesOfSetting(clusterFile, "") {
		last := name[strings.LastIndex(name, ".")+1:]
		if !strings.Contains(written, "- `"+last+"` (") && !strings.Contains(written, "### `"+name+"`") {
			t.Errorf("%s is not in the reference", name)
		}
	}
}
