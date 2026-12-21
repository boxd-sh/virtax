package provider

import (
	"math/big"
	"strings"
	"testing"

	"github.com/BurntSushi/toml"
	"github.com/hashicorp/terraform-plugin-go/tftypes"
)

func settingsOf(t *testing.T, text string) tftypes.Value {
	t.Helper()
	var file map[string]any
	if _, err := toml.Decode(text, &file); err != nil {
		t.Fatal(err)
	}
	return asSettings(t, file)
}

const oneControl = "[[control]]\nname = \"ctl-0\"\n"

func TestRefuses(t *testing.T) {
	cases := []struct {
		name, file, says string
	}{
		{"a word that is not the setting's", oneControl + "[[worker]]\nname = \"w\"\nmove_way = \"sideways\"\n", `worker[0].move_way is "sideways", which is none of its words: "straight", "pool"`},
		{"a word in a list", "[cluster]\n[[cluster.guest_services]]\nhooks = [\"after-wake\", \"before-lunch\"]\n" + oneControl, `cluster.guest_services[0].hooks[1] is "before-lunch"`},
		{"an address", "[[control]]\nname = \"c\"\nlisten = \"192.0.2.300\"\n", `control[0].listen is "192.0.2.300", which is not an IP address`},
		{"an IPv4 address", oneControl + "[[worker]]\nname = \"w\"\nat = \"2001:db8::1\"\n", `worker[0].at is "2001:db8::1", which is not an IPv4 address`},
		{"an address and a port", "[[control]]\nname = \"c\"\napi_listen = \"192.0.2.10\"\n", `control[0].api_listen is "192.0.2.10", which is not an address and a port`},
		{"a size", oneControl + "[[worker]]\nname = \"w\"\n[worker.storage.pools.p]\nfile = \"/f\"\nsize = \"64GB\"\n", `worker[0].storage.pools["p"].size is "64GB", which is not a size`},
		{"an overcommit below one", oneControl + "[cluster.worker]\novercommit = 0.5\n", `cluster.worker.overcommit is "0.5": overcommit is a number no less than 1, or "disabled"`},
		{"an overcommit word", oneControl + "[cluster.worker]\novercommit = \"off\"\n", `cluster.worker.overcommit is "off"`},
		{"a number out of its range", oneControl + "[[worker]]\nname = \"w\"\n[worker.storage]\nqueues = 0\n", `worker[0].storage.queues is 0, and it takes a whole number from 1 to 65535`},
		{"a node without a name", oneControl + "[[ingress]]\nname = \" \"\n", `ingress[0].name is empty: every node has a name of its own`},
		{"two nodes of one name", oneControl + "[[worker]]\nname = \"ctl-0\"\n", `worker[0].name is "ctl-0", the name of control[0] too`},
		{"no control node", "[[worker]]\nname = \"w\"\n", `control is one control node, or three, or five: the settings give none`},
		{"two control nodes", oneControl + "[[control]]\nname = \"ctl-1\"\n", `the settings give 2`},
		{"six control nodes", strings.Repeat("[[control]]\n", 0) + "[[control]]\nname=\"a\"\n[[control]]\nname=\"b\"\n[[control]]\nname=\"c\"\n[[control]]\nname=\"d\"\n[[control]]\nname=\"e\"\n[[control]]\nname=\"f\"\n", `the settings give 6`},
		{"a pool of two forms", oneControl + "[[worker]]\nname = \"w\"\n[worker.storage.pools.p]\nnguid = \"00000000000040008000000000000001\"\nfile = \"/f\"\n", `says nguid of a pool on an NVMe namespace and file of a pool in a file`},
		{"a name of another form", oneControl + "[[worker]]\nname = \"w\"\n[worker.storage.pools.p]\nnguid = \"00000000000040008000000000000001\"\nsize = \"1G\"\n", `says nguid, so it is a pool on an NVMe namespace, which takes nguid, store: size is not one of them`},
		{"an endpoint on a zonal Google bucket", oneControl + "[[worker]]\nname = \"w\"\n[worker.storage.pools.p]\nstore = \"gcs\"\nbucket = \"b\"\nprefix = \"p\"\nsize = \"1T\"\nendpoint = \"https://s3.home.arpa\"\n", `worker[0].storage.pools["p"] says store, so it is a pool in a zonal bucket of Google Cloud Storage, which takes store, bucket, prefix, size: endpoint is not one of them`},
		{"a key on a zonal Google bucket", oneControl + "[cluster.worker.storage.pools.p]\nstore = \"gcs\"\nbucket = \"b\"\nkey = { id = \"i\", secret = \"s\" }\n", `cluster.worker.storage.pools["p"] says store, so it is a pool in a zonal bucket of Google Cloud Storage, which takes store, bucket, prefix, size: key is not one of them`},
		{"a store no release knows", oneControl + "[cluster.worker.storage.pools.p]\nstore = \"azure\"\nbucket = \"b\"\n", `cluster.worker.storage.pools["p"].store is "azure", which is none of its words: "s3", "gcs"`},
		{"a name of another issuer kind", oneControl + "[cluster]\n[[cluster.issuers]]\nkind = \"ca\"\nname = \"x\"\ndirectory = \"https://acme.home.arpa\"\n", `cluster.issuers[0] says kind, so it is a CA issuer`},
		{"a name a host service does not have", oneControl + "[cluster]\n[[cluster.host_services]]\nname = \"m\"\nport = 80\n", `cluster.host_services[0].port is not a name the cluster file has`},
		{"a host service value of the wrong kind", oneControl + "[cluster]\n[[cluster.host_services]]\nname = \"m\"\ncommand = \"run\"\n", `cluster.host_services[0].command is a text, and it takes a list`},
		{"a misspelt name in cluster", oneControl + "[cluster]\nname_server = [\"10.0.0.53\"]\n", `cluster.name_server is not a name the cluster file has: cluster takes addresses, name_servers,`},
		{"a misspelt name in a node", "[[control]]\nname = \"c\"\nspar = 2\n", `control[0].spar is not a name the cluster file has`},
		{"a misspelt name deep in a pool", oneControl + "[[worker]]\nname = \"w\"\n[worker.storage.pools.p]\nfile = \"/f\"\nsize = \"1G\"\n[worker.storage.pools.p.key]\nids = \"x\"\n", `worker[0].storage.pools["p"].key.ids is not a name the cluster file has`},
		{"a name cluster.worker does not take", oneControl + "[cluster.worker]\nspare = 2\n", `cluster.worker.spare is not a name the cluster file has`},
		{"a text that is not a number", oneControl + "[[worker]]\nname = \"w\"\nspare = \"several\"\n", `worker[0].spare is "several", which is not a number`},
		{"a table where a list is taken", "control = { name = \"c\" }\n", `control is an object, and it takes a list`},
		{"a variable of the wrong shape", oneControl + "[cluster]\n[[cluster.host_services]]\nname = \"m\"\nvariables = { A = { store = \"s\", secret = \"n\" } }\n", `cluster.host_services[0].variables["A"].secret is not a name the cluster file has`},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			strictNames = false
			defer func() { strictNames = true }()
			o := readThroughProtocol(t, settingsOf(t, c.file))
			if len(o.problems) == 0 {
				t.Fatalf("not refused")
			}
			var said []string
			for _, d := range o.problems {
				if d.Summary != notACluster {
					t.Errorf("summary %q", d.Summary)
				}
				said = append(said, d.Detail)
				if strings.Contains(d.Detail, c.says) {
					return
				}
			}
			t.Errorf("no refusal says %q; said %q", c.says, said)
		})
	}
}

func TestTakesWhatTheRestIsTheInstallers(t *testing.T) {
	o := readThroughProtocol(t, settingsOf(t, oneControl+"[[worker]]\nname = \"w\"\n[worker.storage]\npush_before_stop = 500\nchunk = 3\n"))
	renderedText(t, o)
}

func TestRenderedIsUnknownWhileASettingIs(t *testing.T) {
	settings := settingsOf(t, oneControl+"[[worker]]\nname = \"w\"\nat = \"192.0.2.20\"\n")
	unknownAt := tftypes.NewAttributePath().WithAttributeName("worker").WithElementKeyInt(0).WithAttributeName("at")
	settings, err := tftypes.Transform(settings, func(p *tftypes.AttributePath, v tftypes.Value) (tftypes.Value, error) {
		if p.Equal(unknownAt) {
			return tftypes.NewValue(tftypes.String, tftypes.UnknownValue), nil
		}
		return v, nil
	})
	if err != nil {
		t.Fatal(err)
	}
	o := readThroughProtocol(t, settings)
	if len(o.problems) > 0 {
		t.Fatalf("refused: %v", o.problems[0].Detail)
	}
	if o.rendered.IsKnown() {
		t.Fatal("rendered is known while worker[0].at is not")
	}
}

func TestJudgesWhatIsKnownWhileOtherSettingsAreNot(t *testing.T) {
	settings := settingsOf(t, oneControl+"[[worker]]\nname = \"w\"\nat = \"192.0.2.20\"\nmove_way = \"sideways\"\n")
	unknownAt := tftypes.NewAttributePath().WithAttributeName("worker").WithElementKeyInt(0).WithAttributeName("at")
	settings, _ = tftypes.Transform(settings, func(p *tftypes.AttributePath, v tftypes.Value) (tftypes.Value, error) {
		if p.Equal(unknownAt) {
			return tftypes.NewValue(tftypes.String, tftypes.UnknownValue), nil
		}
		return v, nil
	})
	o := readThroughProtocol(t, settings)
	if len(o.problems) != 1 || !strings.Contains(o.problems[0].Detail, "move_way") {
		t.Fatalf("want move_way refused alone, got %v", o.problems)
	}
}

func unknownAt(t *testing.T, settings tftypes.Value, at *tftypes.AttributePath) tftypes.Value {
	t.Helper()
	settings, err := tftypes.Transform(settings, func(p *tftypes.AttributePath, v tftypes.Value) (tftypes.Value, error) {
		if p.Equal(at) {
			return tftypes.NewValue(v.Type(), tftypes.UnknownValue), nil
		}
		return v, nil
	})
	if err != nil {
		t.Fatal(err)
	}
	return settings
}

// What is unknown at plan is judged at apply, when the stack has made it.
func TestJudgesTheUnknownPartOnceItIsKnown(t *testing.T) {
	known := settingsOf(t, oneControl+"[[worker]]\nname = \"w\"\nat = \"192.0.2.300\"\n")
	atPlan := unknownAt(t, known, tftypes.NewAttributePath().WithAttributeName("worker").WithElementKeyInt(0).WithAttributeName("at"))
	if o := validateOnly(t, atPlan); len(o) > 0 {
		t.Fatalf("refused at plan, where worker[0].at is unknown: %s", o[0].Detail)
	}
	o := readOnly(t, known)
	if len(o.problems) != 1 || !strings.Contains(o.problems[0].Detail, `worker[0].at is "192.0.2.300", which is not an IPv4 address`) {
		t.Fatalf("want worker[0].at refused at apply, got %v", o.problems)
	}
}

// An unknown node, or an unknown list of nodes, is judged when known.
func TestAnUnknownListOfNodesIsJudgedWhenKnown(t *testing.T) {
	settings := settingsOf(t, oneControl+"[[worker]]\nname = \"ctl-0\"\n")
	atPlan := unknownAt(t, settings, tftypes.NewAttributePath().WithAttributeName("worker"))
	if o := validateOnly(t, atPlan); len(o) > 0 {
		t.Fatalf("refused at plan: %s", o[0].Detail)
	}
	if o := readOnly(t, settings); len(o.problems) == 0 {
		t.Fatal("two nodes of one name taken at apply")
	}
}

const secret = "SECRET-7f3a"

// No refusal quotes a value of a setting that may hold a secret, whatever is
// wrong with it.
func TestNoRefusalQuotesASecret(t *testing.T) {
	strictNames = false
	defer func() { strictNames = true }()
	file := oneControl + `
[cluster.sign_in]
secret = { a = "` + secret + `" }
[cluster.telemetry]
headers = { Authorization = ["` + secret + `"] }
[[cluster.issuers]]
kind = "ca"
key = ["` + secret + `"]
account = { key_id = ["` + secret + `"], key = { x = "` + secret + `" } }
[[worker]]
name = "w"
[worker.storage.pools.p]
endpoint = "https://s3.home.arpa"
key = { id = ["` + secret + `"], secret = { s = "` + secret + `" } }
`
	o := readThroughProtocol(t, settingsOf(t, file))
	if len(o.problems) < 7 {
		t.Errorf("want a refusal of each secret, got %d", len(o.problems))
	}
	for _, d := range o.problems {
		if strings.Contains(d.Summary+d.Detail, secret) {
			t.Errorf("a refusal quotes a secret: %s", d.Detail)
		}
	}
}

// A secret the stack gives is rendered as given.
func TestRendersASecret(t *testing.T) {
	file := oneControl + "[[worker]]\nname = \"w\"\n[worker.storage.pools.p]\nendpoint = \"https://s3.home.arpa\"\nkey = { id = \"id-1\", secret = \"" + secret + "\" }\n"
	text := renderedText(t, readThroughProtocol(t, settingsOf(t, file)))
	if !strings.Contains(text, `key = { id = "id-1", secret = "`+secret+`" }`) {
		t.Fatalf("the secret is not rendered:\n%s", text)
	}
}

// The setting is named by its path into the argument's value.
func TestARefusalHasThePathIntoTheValue(t *testing.T) {
	o := readThroughProtocol(t, settingsOf(t, oneControl+"[[worker]]\nname = \"w\"\n[worker.storage.pools.p]\nfile = \"/f\"\nsize = \"64GB\"\n"))
	if len(o.problems) != 1 {
		t.Fatalf("got %v", o.problems)
	}
	want := tftypes.NewAttributePath().WithAttributeName("worker").WithElementKeyInt(0).WithAttributeName("storage").WithAttributeName("pools").WithAttributeName("p").WithAttributeName("size")
	if !o.problems[0].Attribute.Equal(want) {
		t.Fatalf("path %s, want %s", o.problems[0].Attribute, want)
	}
}

func replacedAt(t *testing.T, settings tftypes.Value, at *tftypes.AttributePath, with tftypes.Value) tftypes.Value {
	t.Helper()
	settings, err := tftypes.Transform(settings, func(p *tftypes.AttributePath, v tftypes.Value) (tftypes.Value, error) {
		if p.Equal(at) {
			return with, nil
		}
		return v, nil
	})
	if err != nil {
		t.Fatal(err)
	}
	return settings
}

func set(texts ...string) tftypes.Value {
	items := make([]tftypes.Value, len(texts))
	for i, text := range texts {
		items[i] = tftypes.NewValue(tftypes.String, text)
	}
	return tftypes.NewValue(tftypes.Set{ElementType: tftypes.String}, items)
}

func refusedSaying(t *testing.T, settings tftypes.Value, says string) {
	t.Helper()
	strictNames = false
	defer func() { strictNames = true }()
	o := readThroughProtocol(t, settings)
	var said []string
	for _, d := range o.problems {
		if strings.Contains(d.Detail, says) {
			return
		}
		said = append(said, d.Detail)
	}
	t.Errorf("no refusal says %q; said %q", says, said)
}

func settingsWith(t *testing.T, text string, change func(file map[string]any)) tftypes.Value {
	t.Helper()
	var file map[string]any
	if _, err := toml.Decode(text, &file); err != nil {
		t.Fatal(err)
	}
	change(file)
	return asSettings(t, file)
}

func tableIn(file map[string]any, keys ...string) map[string]any {
	m := file
	for _, k := range keys {
		switch next := m[k].(type) {
		case map[string]any:
			m = next
		case []map[string]any:
			m = next[0]
		}
	}
	return m
}

// A set's order is Terraform's, not the stack's: it is refused wherever a
// list is taken, so nothing is rendered reordered.
func TestRefusesASetWhereAListIsTaken(t *testing.T) {
	file := oneControl + "[cluster]\nname_servers = [\"10.0.0.53\"]\n[[cluster.host_services]]\nname = \"m\"\ncommand = [\"run\"]\nconfig = { paths = [\"/a\"] }\n"
	cases := map[string]struct {
		in   []string
		key  string
		says string
	}{
		"name_servers": {[]string{"cluster"}, "name_servers", "cluster.name_servers is a set, whose order is Terraform's own and not the stack's, and it takes a list: give it as a list, or as tolist(...)"},
		"command":      {[]string{"cluster", "host_services"}, "command", "cluster.host_services[0].command is a set"},
		"config":       {[]string{"cluster", "host_services", "config"}, "paths", `cluster.host_services[0].config["paths"] is a set`},
	}
	for name, c := range cases {
		t.Run(name, func(t *testing.T) {
			refusedSaying(t, settingsWith(t, file, func(f map[string]any) { tableIn(f, c.in...)[c.key] = set("b", "a") }), c.says)
		})
	}
	t.Run("control", func(t *testing.T) {
		node := tftypes.Object{AttributeTypes: map[string]tftypes.Type{"name": tftypes.String}}
		nodes := tftypes.NewValue(tftypes.Set{ElementType: node}, []tftypes.Value{tftypes.NewValue(node, map[string]tftypes.Value{"name": tftypes.NewValue(tftypes.String, "ctl-0")})})
		refusedSaying(t, settingsWith(t, oneControl, func(f map[string]any) { f["control"] = nodes }), "control is a set")
	})
}

func TestShowsTheListFormOfOneWord(t *testing.T) {
	refusedSaying(t, settingsOf(t, oneControl+"[cluster]\n[[cluster.issuers]]\nkind = \"acme\"\nchallenges = \"http-01\"\n"),
		`cluster.issuers[0].challenges is a text, and it takes a list, even of one: challenges = ["http-01"]`)
}

// A number TOML cannot carry is refused, not rendered.
func TestRefusesANumberTheFileCannotCarry(t *testing.T) {
	file := oneControl + "[cluster]\nmove_still = 0.05\n[[cluster.host_services]]\nname = \"m\"\nconfig = { n = 1 }\n"
	config := tftypes.NewAttributePath().WithAttributeName("cluster").WithAttributeName("host_services").WithElementKeyInt(0).WithAttributeName("config").WithAttributeName("n")
	past, _ := new(big.Float).SetString("9223372036854775808")
	huge, _ := new(big.Float).SetString("1e400")
	cases := map[string]struct {
		at   *tftypes.AttributePath
		n    *big.Float
		says string
	}{
		"a whole number past 64 bits in config": {config, past, `cluster.host_services[0].config["n"] is 9223372036854775808, a number a cluster file cannot carry`},
		"an infinite number in config":          {config, new(big.Float).SetInf(false), `config["n"] is +Inf, a number a cluster file cannot carry`},
		"a number past a float in config":       {config, huge, `config["n"] is 1e+400, a number a cluster file cannot carry`},
		"a number past a float in move_still":   {tftypes.NewAttributePath().WithAttributeName("cluster").WithAttributeName("move_still"), huge, `cluster.move_still is 1e+400, a number a cluster file cannot carry`},
	}
	for name, c := range cases {
		t.Run(name, func(t *testing.T) {
			refusedSaying(t, replacedAt(t, settingsOf(t, file), c.at, tftypes.NewValue(tftypes.Number, c.n)), c.says)
		})
	}
	refusedSaying(t, settingsOf(t, oneControl+"[[worker]]\nname = \"w\"\nspare = \"1e30\"\n"), "worker[0].spare is 1000000000000000000000000000000, and it takes a whole number from 0 to 4294967295")
}
