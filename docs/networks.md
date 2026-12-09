# Networks

A network is a set of machines that reach each other. A machine joins a network through a net, one of its devices. Machines whose nets are on the same network reach each other on every port and protocol. Nothing on another network reaches them.

```text
$ vx network create --name backend
  ID: net_9d3f1b6e0a2c4e7a81c5
Name: backend
```

Every net gets an address that no other net in the cluster has, picked when the machine is made, or the one you give. It comes from the block the cluster gives machines, `10.64.0.0/10` unless whoever runs the cluster set another. So a machine can have nets on several networks without its addresses ever clashing:

```text
$ vx machine create dsk_0b9f37c2e15a4d6b9e70 --name api-1 \
    --net eth0=net_7c1e5a90b2d44f0e8a31 \
    --net eth1=net_9d3f1b6e0a2c4e7a81c5:10.64.4.10
```

A network can also have a range of its own, a block within the cluster's that no other network's range shares. Its nets then get their addresses from that range, and an address you give must be in it:

```text
$ vx network create --name db --range 10.70.4.0/24
   ID: net_2a6c8e1f4b9d4c07a3e5
 Name: db
Range: 10.70.4.0/24
```

A net keeps its address for as long as the machine has it, through stops, hibernation and moves. A machine started from a point gets new addresses unless you give the old ones. Inside an oci machine init sets each net's address, its gateway and its name servers. An efi machine asks for them over DHCP.

A network can be removed once no machine has a net on it.

## Names

A net can have names that the other machines on its network find it by. A machine on the same network that looks up one of the names gets the net's address. A machine on any other network gets whatever the outside says of that name, as if the net did not exist.

```text
$ vx machine create dsk_18d4e2a7c06b4f93a5e1 --name db-1 \
    --net eth0=net_9d3f1b6e0a2c4e7a81c5 --known-as eth0=db
$ vx machine names mch_c7a20f4e9b1d4a3685f2 eth0 db db.backend.internal
The names of the machine mch_c7a20f4e9b1d4a3685f2: eth0: db, db.backend.internal
```

A name is written whole, one label or several, and nothing is added to it. Several nets on one network can share a name, and a lookup answers with the addresses of all of them, which is how several machines behind one service get one name. Only nets of machines that are running or paused answer.

## Going out

What a machine sends to the outside leaves through the worker it runs on, under that worker's outside address. Each net can be told what it may send out: everything, which is what it gets unless you say, nothing, or what a list of rules allows.

```text
$ vx machine egress mch_4e2d81f6a09c4b37d512 eth0 \
    --rule 'deny 0.0.0.0/0 tcp 25' --rule 'allow 10.0.0.0/8'
What the machine mch_4e2d81f6a09c4b37d512 may send out: eth0: deny 0.0.0.0/0 tcp 25; allow 10.0.0.0/8
$ vx machine egress mch_4e2d81f6a09c4b37d512 eth0 --none
```

A net can be given its rules from the start, so that it never sends what it should not: `vx machine create` takes `--egress NET=all`, `NET=none` or `NET=RULE` once for each rule, and `vx machine plug` takes `--none` or `--rule`:

```text
$ vx machine create dsk_18d4e2a7c06b4f93a5e1 --net eth0=net_7c1e5a90b2d44f0e8a31 --egress eth0=none
$ vx machine plug mch_4e2d81f6a09c4b37d512 net eth1 net_7c1e5a90b2d44f0e8a31 --rule 'allow 10.0.0.0/8'
```

A rule is `allow` or `deny`, a block of addresses, and optionally a protocol (`tcp`, `udp` or `icmp`) and ports, such as `allow 10.0.0.0/8 tcp 80,443,8000-8099`. Rules are tried in order, the first that matches decides, and what no rule matches is let out. Rules only judge what goes to the outside. Machines on the same network always reach each other.

## Coming in

Nothing from the outside reaches a machine's address directly. The outside comes in through the ingress nodes, by a public port, an SSH gateway or a host, and only to what you have pointed them at. See [Reaching machines](reaching-machines.md).
