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

A rule is `allow` or `deny`, a block of addresses, and optionally a protocol (`tcp`, `udp` or `icmp`) and ports, such as `allow 10.0.0.0/8 tcp 80,443,8000-8099`. Rules are tried in order, the first that matches decides, and what no rule matches is let out. A net has at most 32 rules, a rule counting once for each port or span of ports it names and once when it names none: `allow 10.0.0.0/8 tcp 80,443,8000-8099` counts as 3. A list that counts more is refused. Rules only judge what goes to the outside. Machines on the same network always reach each other.

The cluster's nodes are not the outside. Whatever its rules say, a machine opens nothing to a node's address on the network between the hosts (a worker's, an ingress node's or a control node's), nor to any address of the worker it runs on: its card's, its outside address, its loopback, its broadcast addresses, anything the worker's local table delivers to it (a single address or a whole range), an address the worker is given later. The worker reads all of its own addresses and its local table each time its program starts, before it attaches anything to the machines' traffic, and follows each address or local route added or taken away from then on; an address given while the worker's program is stopped is kept from machines only once the program is back. It is dropped where it enters the worker, with no answer. At its gateway a machine asks for names, over UDP or TCP to port 53, asks for its settings (DHCP) and asks where an address is (ARP), and is answered nothing else: not a ping, not another port. A question for a name that the machine cuts into fragments is not answered: only its first fragment reaches the gateway. What a machine sends to every address at once (255.255.255.255), to every address of the machines' network (its broadcast address) or to a group of addresses (multicast) reaches nobody, its worker included, whatever the protocol: machines share no segment, and the one such packet that is answered is its question for its settings. A host service is reached at its address on every port. What a node opened to the machine is still answered, and nothing else is: the node that opens a TCP connection or sends a UDP datagram to a machine keeps a record of it, and what the machine sends that node passes only when it answers a recorded flow, the same two addresses and ports the other way round, wherever the machine has moved since. A reset of a recorded flow is an answer too. Anything else the machine sends to a node as an answer is dropped as an opening is, whatever its flags say; so is every ICMP message, errors included, and a control node is sent nothing at all. A UDP answer the machine cuts into fragments loses all but its first fragment: a later one carries no ports to judge it by and is dropped, so a node that needs large UDP answers from a machine gets none. A node records only what it opens from an address a machine could not answer otherwise: an address of its own or of another node, or the gateway's address from any port but 53. From the gateway's address a packet from port 53 is the names' answer and is never recorded, since a machine reaches port 53 there anyway; a host service answers from an address of its own, and answers from the outside come from the outside, and neither is recorded either. So nothing a machine sends, nor anything it is answered, makes an entry. A node keeps about a million flows it opened, putting out the least recently used one when full, so a connection idle for longer than it takes that node to open a million others of its own is cut. A node given by a host name, rather than an IP address, is kept out the same way at every IPv4 address its name resolves to: each worker resolves it aside and again every 30 seconds, a name that did not resolve included, and keeps the last addresses it had while the name does not resolve; until it first resolves on that worker it is not kept out. Another node's outside address a machine reaches as anyone outside does, through its rules and the worker's card, so only that node's own firewall stands in the way; the outside address of the worker the machine runs on it does not reach at all. The cluster's public ports and hosts it reaches as anyone outside does. A TCP connection a machine asks for to an address its worker has no route to is dropped with no answer, as is anything it opens while the worker cannot look up its own routes; a UDP datagram to such an address is refused by the worker's own routing, which tells the machine so with an ICMP unreachable from the worker's address.

## Coming in

Nothing from the outside reaches a machine's address directly. The outside comes in through the ingress nodes, by a public port, an SSH gateway or a host, and only to what you have pointed them at. See [Reaching machines](reaching-machines.md).
