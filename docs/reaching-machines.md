# Reaching machines from the outside

The outside reaches machines through the cluster's ingress nodes. They hold the outside addresses, and they pass on only what you have pointed somewhere: a public port, an SSH gateway, or a host. A machine is never given an outside address of its own. Many machines share the cluster's addresses, each on ports of their own.

The outside addresses come in ranges, which whoever runs the cluster sets in its configuration. A range is for public ports and gateways, or for hosts:

```text
$ vx range list
NAME    USE    BLOCKS           PORTS  HELD
public  ports  198.51.100.0/29         8
web     hosts  203.0.113.10/32         1
```

Each of the three ways in can be limited to callers from some blocks of addresses (`--from` when you make it, `allow` afterwards). The ingress node drops everything else before it reaches a worker.

## Public ports

A public port is one TCP or UDP port on an outside address, sent to a port of one of a machine's nets:

```text
$ vx port allocate public tcp --to mch_4e2d81f6a09c4b37d512:eth0:5432 --from 192.0.2.0/24 --name db
     ID: prt_3e8a1c5f07b24d96a2c1
   Name: db
Address: 198.51.100.3:20000/tcp
  Range: public
     To: mch_4e2d81f6a09c4b37d512:eth0:5432
   From: 192.0.2.0/24
```

`--address` and `--port` pick the outside address and port, or a span of ports to take one from (`--port 20000-20099`). The machine sees the caller's own address. `vx port route` points the port at another machine, or at nothing, and `vx port release` gives it back to its range. A port whose machine is not running, or that points at nothing, drops what arrives. When its machine is removed, the port points at nothing.

A machine's answers go back through the ingress node the call came through, and leave from it. A range for ports can instead say, in the cluster's configuration, that its answers leave from the worker (`answers = "from-worker"`): the worker the machine runs on sends them out of its own card under the public port's address and port, and the ingress node carries only what arrives. The workers' network has to accept packets from the range's addresses. A worker learns a caller's public port from the packets the ingress node sends it, and only a packet that still fits the network with that note carries it: a connection whose every packet is full size never teaches the worker, and its answers go back through the ingress node, slower but whole. Either way the machine sees the caller's own address, `--from` is enforced at the ingress node, and a connection goes on when its machine moves. What a machine opens itself always leaves under its worker's address. Each worker and each ingress node reads the key as its program starts: after it is changed, answers leave as it says only once the program of every worker and of every ingress node has started again.

As a caller opens a TCP connection through a public port, the ingress node lowers the largest segment it offers to the range's `largest_segment` (1360 bytes unless the configuration says otherwise), so the machine never sends that caller a segment bigger than paths narrower than its own net carry. The outside's word that a packet was too big comes back to the public address and does not reach the machine, so this cap is what keeps such connections from stalling; UDP gets no such help.

## SSH gateways

An SSH gateway lets a person or a program into an oci machine with any SSH client. The ingress node answers as the SSH server and passes each session to init inside the machine. The machine needs no SSH server and no net.

```text
$ vx gateway create public --to mch_4e2d81f6a09c4b37d512 --key ~/.ssh/id_ed25519.pub --name web-1-ssh
      ID: gtw_d27b4f0a9c1e4853b7a6
    Name: web-1-ssh
 Address: 198.51.100.3:20001
   Range: public
      To: mch_4e2d81f6a09c4b37d512
    From: everyone
Host key: SHA256:Xq3k0mHfA2p7Lw9rT1cVb5nYz8sEuJ4dGiO6aKxRlQe
    Keys: shk_80c4e1b7a35f4d29c6e8  SHA256:7hTbQ2vNc9WmLr4xK1aZsE0pYuF3oJ6dGiH8kVwBnMq
 Connect: ssh -p 20001 USER@198.51.100.3

$ ssh -p 20001 root@198.51.100.3
```

Shells with a terminal, commands, `scp`, `sftp` and port forwarding all work. `vx gateway authorize` lets another key in, optionally only as some users inside, and `vx gateway revoke` takes a key away and ends its sessions. `vx gateway point` sends the gateway's clients to another machine, or nowhere, and `vx gateway allow` changes which callers it answers. A client that signs in while the machine is stopped, paused or hibernated is told so, and the connection ends. When its machine is removed, the gateway points nowhere.

## Hosts

A host makes a port of a machine reachable by a name in DNS, on ports 80 and 443 of the addresses for hosts:

```text
$ vx host create www.example.com --to mch_4e2d81f6a09c4b37d512:8080
            ID: hst_51f9d3a0c82e4b67a4d3
      Hostname: www.example.com
          Mode: http
            To: mch_4e2d81f6a09c4b37d512:8080
   Certificate: crt_0a6e2b8d4f193c57e1b9
          From: everyone
PROXY protocol: no
         Wakes: no
           DNS: in the zone zon_e4c08b2f6a1d4973d5a0
         Ready: no

$ vx host wait hst_51f9d3a0c82e4b67a4d3
```

A host has one of three modes. With `http`, the default, the ingress node ends TLS with the host's certificate, sends callers on port 80 over to HTTPS, and passes each request to the machine with the caller's address in `X-Forwarded-For`, `X-Forwarded-Proto` and `X-Forwarded-Host`. With `tls`, it ends TLS and passes what is inside on as plain TCP. With `pass`, it reads the name the caller asks for and passes the whole connection on, and the machine ends TLS itself. With `--proxy-protocol`, each connection to the machine starts with the PROXY protocol's header, which carries the caller's address in any mode; `vx host proxy-protocol HOST on` or `off` changes it later.

A name can be a wildcard one level deep, such as `*.preview.example.com`. Two hosts never have the same name. A host reaches its machine on the machine's first net. `vx host route` sends it to another machine or port with `--to`, or nowhere without it, and `vx host allow` changes which callers it lets in, with `--from` once for each block of addresses, or everyone without it. `vx port route --to` and `vx port allow --from` do the same for a port. When the machine is not running, an `http` host answers 502, and the other modes close the connection. A host made without `--to` points nowhere, and so does one whose machine is removed: `vx host get` says `nowhere` on its `To` line, and it answers as for a machine that is not running until it is routed again.

A host made with `--wakes` wakes its machine when it is hibernated: a connection that arrives for it is held while the cluster wakes the machine, for ten seconds at most, and then passed on.

A host is ready when its name resolves to the addresses for hosts and its certificate has been issued. A name in one of the cluster's [zones](#zones) resolves as soon as the host is made, once the zone has been handed to the cluster. Any other name is yours to point at the addresses for hosts, which `vx host get` shows on its `DNS` line.

## Zones

A zone is a domain the cluster answers DNS for, itself and every name under it. Every host whose name is in a zone gets an address record there, kept for as long as the host exists. You can set other records yourself:

```text
$ vx zone create example.com
          ID: zon_e4c08b2f6a1d4973d5a0
      Domain: example.com
Name servers: ns1.virtax.example
              ns2.virtax.example
   Delegated: no

No records.

$ vx zone set zon_e4c08b2f6a1d4973d5a0 example.com txt 'v=spf1 -all'
```

A record is `a`, `aaaa`, `cname`, `txt`, `mx` or `caa`, kept for 5 minutes by others unless you give `--ttl`. `vx zone set` replaces any record of the same name and kind, and `vx zone unset` removes one.

You hand the domain to the cluster by adding NS records for the zone's name servers at the domain's registrar or parent zone. Until then, nothing in the zone resolves from the outside, and its hosts are not ready.

## Certificates

Every host shows a certificate. Unless you say otherwise, it gets one from the cluster's default issuer when you make it. The issuers are set in the cluster's configuration: ACME authorities such as Let's Encrypt, proving the name over HTTP or over DNS, and certificate authorities whose key the cluster holds. `vx issuer list` shows them.

You can also get a certificate for several names yourself and give it to hosts, or bring one made elsewhere:

```text
$ vx certificate issue letsencrypt-dns example.com '*.example.com'
$ vx certificate import sto_2b7d9e04a1c64f38e5b0/cert sto_2b7d9e04a1c64f38e5b0/key
$ vx host certify hst_51f9d3a0c82e4b67a4d3 --certificate crt_7e1a4c09b3d25f68a0c4
```

The cluster renews what it issues before it runs out and replaces it on every ingress node without cutting a connection. `vx certificate renew` gets one anew at once, and `vx certificate wait` waits until one is issued. An order that fails is tried again by itself an hour later. Proving a wildcard name needs DNS, so its domain has to be one of the cluster's zones.
