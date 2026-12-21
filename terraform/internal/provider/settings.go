package provider

// The cluster file's names, written out by hand in the order of the example
// cluster file of the virtax release this provider follows. Each name is the
// file's own, and each table, list of tables and table by name is arranged as
// the file arranges it.

type kind int

const (
	kText kind = iota
	kAddress
	kAddressV4
	kSocket
	kWhole
	kFraction
	kYesNo
	kSize
	kOvercommit
	kWord
	kTexts
	kWords
	kSockets
	kWholes
	kTextsByName
	kTable
	kTables
	kTablesByName
	kVariable
	kAnything
)

type setting struct {
	name      string
	kind      kind
	doc       string
	words     []string
	least     int64
	most      int64
	fields    []*setting
	inline    bool
	sensitive bool
	dynamic   bool
	forms     []form
	kindIs    string
}

// A form is one of the shapes a table may take, such as a pool on an NVMe
// namespace, a file or a bucket: a table of one form names none of another's.
type form struct {
	called string
	word   string
	names  []string
}

func (s *setting) field(name string) *setting {
	for _, f := range s.fields {
		if f.name == name {
			return f
		}
	}
	return nil
}

func text(name, doc string) *setting { return &setting{name: name, kind: kText, doc: doc} }
func address(name, doc string) *setting {
	return &setting{name: name, kind: kAddress, doc: doc}
}
func addressV4(name, doc string) *setting {
	return &setting{name: name, kind: kAddressV4, doc: doc}
}
func socket(name, doc string) *setting { return &setting{name: name, kind: kSocket, doc: doc} }
func whole(name string, least, most int64, doc string) *setting {
	return &setting{name: name, kind: kWhole, least: least, most: most, doc: doc}
}
func fraction(name, doc string) *setting { return &setting{name: name, kind: kFraction, doc: doc} }
func yesNo(name, doc string) *setting    { return &setting{name: name, kind: kYesNo, doc: doc} }
func size(name, doc string) *setting     { return &setting{name: name, kind: kSize, doc: doc} }
func overcommit(doc string) *setting {
	return &setting{name: "overcommit", kind: kOvercommit, doc: doc}
}
func word(name string, words []string, doc string) *setting {
	return &setting{name: name, kind: kWord, words: words, doc: doc}
}
func texts(name, doc string) *setting { return &setting{name: name, kind: kTexts, doc: doc} }
func wordList(name string, words []string, doc string) *setting {
	return &setting{name: name, kind: kWords, words: words, doc: doc}
}
func sockets(name, doc string) *setting { return &setting{name: name, kind: kSockets, doc: doc} }
func wholes(name string, least, most int64, doc string) *setting {
	return &setting{name: name, kind: kWholes, least: least, most: most, doc: doc}
}
func textsByName(name, doc string) *setting {
	return &setting{name: name, kind: kTextsByName, doc: doc}
}
func table(name, doc string, fields ...*setting) *setting {
	return &setting{name: name, kind: kTable, doc: doc, fields: fields}
}
func tables(name, doc string, fields ...*setting) *setting {
	return &setting{name: name, kind: kTables, doc: doc, fields: fields}
}
func tablesByName(name, doc string, fields ...*setting) *setting {
	return &setting{name: name, kind: kTablesByName, doc: doc, fields: fields}
}

func (s *setting) secret() *setting  { s.sensitive = true; return s }
func (s *setting) inlined() *setting { s.inline = true; return s }
func (s *setting) untyped() *setting { s.dynamic = true; return s }
func (s *setting) shapes(kindIs string, forms ...form) *setting {
	s.kindIs = kindIs
	s.forms = forms
	return s
}

const (
	u16  = 1<<16 - 1
	u32  = 1<<32 - 1
	most = 1<<63 - 1
)

var (
	moveWays        = []string{"straight", "pool"}
	moveConnections = []string{"each", "shared"}
	moveReaders     = []string{"mapping", "module"}
)

func putAway() *setting {
	return table("put_away", "A host-module swap file for cold guest memory pages.",
		text("file", "The file, an absolute path, the worker creates and preallocates."),
		size("size", "The file's size, such as 64GiB."),
		size("keep", "How much memory machines hold before pages are put away, such as 100GiB."),
	).inlined()
}

func pools() *setting {
	return tablesByName("pools", "The storage pools by name: each an NVMe namespace (nguid), a file (file and size), a bucket of an S3-compatible store, or a zonal bucket of Google Cloud Storage.",
		text("nguid", "The NVMe namespace's NGUID, 32 hex digits."),
		text("file", "A file-backed pool's file."),
		word("store", []string{"s3", "gcs"}, "A bucket's store: \"s3\", an S3-compatible one (left out, the same), or \"gcs\", a zonal bucket of Google Cloud Storage in the workers' own zone."),
		text("endpoint", "An S3-compatible bucket's endpoint, an https:// address."),
		text("bucket", "The bucket's name."),
		text("region", "An S3-compatible bucket's region."),
		text("prefix", "The part of the bucket the pool is kept under."),
		size("size", "A file's or a bucket's size, such as 64GiB or 1TiB."),
		table("key", "An S3-compatible bucket's key, where the hosts have no credentials of their own from the store.",
			text("id", "The key's id.").secret(),
			text("secret", "The key's secret.").secret(),
		).inlined(),
	).shapes("store",
		form{called: "a pool on an NVMe namespace", names: []string{"nguid", "store"}},
		form{called: "a pool in a file", names: []string{"file", "size", "store"}},
		form{called: "a pool in a bucket of an S3-compatible store", word: "s3", names: []string{"store", "endpoint", "bucket", "region", "prefix", "size", "key"}},
		form{called: "a pool in a zonal bucket of Google Cloud Storage", word: "gcs", names: []string{"store", "bucket", "prefix", "size"}},
	)
}

var clusterFile = table("", "",
	table("release", "Where target servers download Virtax from, and which version.",
		text("url", "The base address releases are fetched from, http:// or https://."),
		text("version", "\"latest\", or a release such as \"0.1.17\"."),
	).untyped(),
	table("cluster", "Cluster-wide settings, and what every node or every worker has alike.",
		text("addresses", "The overlay block machines take their addresses from, such as 10.64.0.0/10."),
		texts("name_servers", "The DNS servers machines' lookups are forwarded to."),
		text("ssh", "How the installer reaches every node that says no ssh of its own."),
		text("at", "The address of every node that says no at of its own."),
		address("listen", "The address every node that says no listen of its own binds."),
		whole("sessions_last", 0, most, "Seconds a console or sign-in session lasts."),
		whole("dead_after", 0, most, "Seconds without a heartbeat before a node is taken for dead."),
		whole("left_behind", 0, most, "Seconds a moved machine's outbound flows stay forwarded through its old worker."),
		fraction("move_still", "Seconds a moving machine is held still for the switch, such as 0.05."),
		fraction("move_still_at_most", "The longest, in seconds, a moving machine may be held still before the switch is called off."),
		whole("raise_after", 0, most, "Seconds every node must have been able to apply newer rules before they are raised."),
		yesNo("usage_reports", "Whether the cluster sends its hourly usage report."),
		tables("ranges", "Public address ranges for ports and for hosts.",
			text("name", "The range's name."),
			word("use", []string{"ports", "hosts"}, "\"ports\" or \"hosts\"."),
			texts("blocks", "The range's blocks of addresses, such as 203.0.113.10/32."),
			tables("only", "The spans of ports a range for ports gives out.",
				whole("from", 1, u16, "The span's first port."),
				whole("to", 1, u16, "The span's last port."),
			).inlined(),
			word("answers", []string{"through-ingress", "from-worker"}, "How answers leave: \"through-ingress\" or \"from-worker\"."),
			whole("largest_segment", 0, u16, "The largest TCP segment, in bytes, a caller may offer through the range."),
		),
		table("api", "The control API on a public HTTPS hostname, through ingress.",
			text("hostname", "The hostname."),
			text("issuer", "The certificate issuer, by name."),
			texts("from", "The source blocks allowed to reach it."),
		),
		table("console", "The web console on a public HTTPS hostname, through ingress.",
			text("hostname", "The hostname."),
			text("issuer", "The certificate issuer, by name."),
			texts("from", "The source blocks allowed to reach it."),
		),
		table("sign_in", "An OIDC sign-in provider for the console and vx login.",
			text("issuer", "The provider's issuer address."),
			text("client", "The client id."),
			text("secret", "The client secret.").secret(),
			text("console", "The console's address."),
			table("admit", "Who is let in.",
				texts("domains", "Email domains let in."),
				texts("emails", "Email addresses let in."),
			).inlined(),
		),
		text("default_issuer", "The certificate issuer used when none is named."),
		tables("issuers", "TLS certificate issuers: kind \"acme\" or kind \"ca\".",
			word("kind", []string{"acme", "ca"}, "\"acme\" or \"ca\"."),
			text("name", "The issuer's name."),
			text("directory", "An ACME issuer's directory address."),
			text("email", "An ACME issuer's account email."),
			wordList("challenges", []string{"http-01", "dns-01"}, "How an ACME issuer proves names: \"http-01\", \"dns-01\" or both."),
			table("account", "An ACME issuer's external account binding: key_id and key, or a file on the control nodes.",
				text("key_id", "The binding's key id.").secret(),
				text("key", "The binding's key.").secret(),
				text("file", "A file on the control nodes holding key_id and key."),
			).inlined().shapes("",
				form{called: "a binding given", names: []string{"key_id", "key"}},
				form{called: "a binding in a file", names: []string{"file"}},
			),
			text("certificate", "A CA issuer's certificate, PEM."),
			text("key", "A CA issuer's key, PEM.").secret(),
			whole("days", 0, u32, "How many days a CA issuer's certificates last."),
		).shapes("kind",
			form{called: "an ACME issuer", word: "acme", names: []string{"kind", "name", "directory", "email", "challenges", "account"}},
			form{called: "a CA issuer", word: "ca", names: []string{"kind", "name", "certificate", "key", "days"}},
		),
		table("evpn", "What the endpoints of the cluster's hosts in an EVPN fabric have in common.",
			whole("as", -most-1, most, "The AS number every host has, when they all have one."),
			texts("links", "The cards cabled to the fabric, when every host names them alike."),
			table("reserved", "The routed networks and route targets no network of the cluster may name.",
				wholes("vnis", 0, u32, "Routed networks, by number."),
				texts("targets", "Route targets, such as 65000:18."),
			).inlined(),
		),
		tables("host_services", "Cluster-managed host services: containers run on workers at fixed overlay addresses.",
			text("name", "The service's name."),
			text("at", "Its overlay address."),
			text("image", "Its image."),
			texts("command", "Its command."),
			texts("args", "Its arguments."),
			&setting{name: "config", kind: kAnything, doc: "Configuration handed to the service as given."},
			&setting{name: "variables", kind: kVariable, doc: "Its variables by name: a text, or { store, name } of a secret."},
		),
		tables("guest_services", "Guest services: hooks run inside machines.",
			text("name", "The service's name."),
			text("image", "Its image."),
			texts("command", "Its command."),
			wordList("hooks", []string{"before-capture", "after-start-from-point", "after-wake"}, "When it runs: \"before-capture\", \"after-start-from-point\", \"after-wake\"."),
			text("keeps", "A directory it keeps."),
		),
		table("telemetry", "OpenTelemetry OTLP export for traces, metrics and logs.",
			text("endpoint", "The collector's address."),
			word("protocol", []string{"grpc", "http"}, "\"grpc\" or \"http\"."),
			textsByName("headers", "Headers sent with every export.").secret().inlined(),
			yesNo("traces", "Whether traces are exported."),
			yesNo("metrics", "Whether metrics are exported."),
			yesNo("logs", "Whether logs are exported."),
			fraction("sample", "The trace sampling ratio, 0 to 1."),
			whole("metrics_every", 1, most, "Seconds between metric exports."),
			textsByName("resource", "Resource attributes by name.").inlined(),
		),
		table("worker", "What every worker shares, said once; a worker's own setting wins.",
			text("outside", "The card machines' traffic to the outside leaves by."),
			overcommit("Memory overcommit: a number no less than 1, or \"disabled\"."),
			putAway(),
			table("storage", "What every worker's storage shares.",
				text("local", "The directory for write-back caching."),
				whole("push_before_stop", 0, most, "Seconds to keep pushing unpushed writes on shutdown."),
				table("target", "The shared NVMe-oF TCP target every worker reaches.",
					sockets("paths", "The target's controller endpoints, address:port."),
					text("subsystem", "The target subsystem's NQN."),
					text("host_nqn", "The host NQN every worker presents."),
				),
				pools(),
			),
		),
	).untyped().secret(),
	tables("control", "The control nodes: one, three or five.",
		text("name", "The node's name."),
		text("ssh", "The ssh target the installer reaches the host by."),
		text("at", "The address, or the name in DNS, the other nodes reach it at."),
		address("listen", "The address its control ports bind."),
		socket("console_listen", "The address and port of the console."),
		socket("api_listen", "An address and port the API also listens at for callers."),
	).untyped(),
	tables("worker", "The worker nodes.",
		text("name", "The node's name."),
		text("ssh", "The ssh target the installer reaches the host by."),
		addressV4("at", "Its IPv4 address on the network the nodes share."),
		address("listen", "The address its ports bind."),
		text("outside", "Its own card to the outside."),
		table("evpn", "This host's endpoint in an EVPN fabric.",
			whole("as", -most-1, most, "Its AS number."),
			text("endpoint", "Its endpoint address."),
			texts("links", "Its cards cabled to the fabric."),
		).inlined(),
		whole("spare", 0, u32, "VMM processes started in advance."),
		overcommit("Memory overcommit: a number no less than 1, or \"disabled\"."),
		putAway(),
		whole("longest", 0, u32, "The longest memory layer chain per region before a merge."),
		word("move_way", moveWays, "How machines move away: \"straight\" or \"pool\"."),
		word("move_connections", moveConnections, "How a move's calls reach the other worker: \"each\" or \"shared\"."),
		word("move_reader", moveReaders, "How a moving machine's memory is read: \"mapping\" or \"module\"."),
		yesNo("move_self_check", "Whether host-module move reads are checked against a mapping."),
		text("scratch", "The scratch directory for OCI image conversion."),
		text("vmm_assets", "The VMM assets cache directory."),
		texts("stretches", "Initial byte slices of shared namespaces, such as storage-1:0..512GiB."),
		table("storage", "Its storage.",
			text("local", "The directory for write-back caching."),
			whole("chunk", 0, most, "The storage chunk size in bytes."),
			whole("queues", 1, u16, "The number of virtio-blk queues."),
			whole("push_before_stop", 0, most, "Seconds to keep pushing unpushed writes on shutdown."),
			table("target", "Its NVMe-oF TCP target.",
				sockets("paths", "The target's controller endpoints, address:port."),
				text("subsystem", "The target subsystem's NQN."),
				text("host_nqn", "The host NQN it presents."),
				text("host_id", "Its own NVMe host id, 32 hex digits."),
				whole("connections", 1, most, "TCP connections per controller."),
				whole("timeout_seconds", 1, most, "The command timeout in seconds."),
			),
			pools(),
		),
	).untyped().secret(),
	tables("ingress", "The ingress nodes.",
		text("name", "The node's name."),
		text("ssh", "The ssh target the installer reaches the host by."),
		text("at", "The address, or the name in DNS, the other nodes reach it at."),
		address("listen", "The address its ports bind."),
		texts("addresses", "The public addresses or blocks it serves."),
		table("dns", "An authoritative DNS listener.",
			text("address", "One of its addresses."),
			text("name", "The public NS hostname delegated to the address."),
		).inlined(),
		texts("edge", "Cards to attach the edge data plane to."),
	).untyped(),
)

// The secret's reference a host service's variable may be in place of a text.
var secretReference = table("", "",
	text("store", "The secret store's id."),
	text("name", "The secret's name in the store."),
)
