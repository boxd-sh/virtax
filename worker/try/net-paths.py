"""The probes of worker/try/net-paths, the same file inside the test's machines, on the outside host and here.

serve [--tcp P] [--udp P] [--http P]   an echo over TCP (a line back for each line), an echo over UDP (each datagram
                                       back as it came) and HTTP: GET /bytes/N streams N bytes of a fixed pattern,
                                       PUT /sink reads its body and answers "bytes sha256".
hcps URL SECONDS                       new HTTPS connections, each GET URL/bytes/1, for SECONDS: "cps N failed F"
cps HOST PORT SECONDS                  new TCP connections, each one line there and back, for SECONDS: "cps N failed F"
keep HOST PORT SECONDS                 one kept TCP connection, a line every 50 ms for SECONDS: "silence MS lines N broke B"
df HOST PORT                           UDP datagrams with the don't-fragment bit, sizes up the sweep: "largest PACKET
                                       below_failed N" (PACKET counts the IP and UDP headers; below_failed is how many
                                       sizes under the largest got no answer)
dns SERVER NAME WANT SECONDS [RATE]    A questions for NAME to SERVER for SECONDS, at most RATE a second when given (0:
                                       as fast as answers come); WANT is an address, "none" (the name must not resolve
                                       to anything) or "any": "rate R answered A wrong W failed F"
pattern N                              the pattern GET /bytes/N streams, to stdout
iperf FILE                             one iperf3 -J answer: "bps B bytes N retrans R segments S lost L packets P"
"""
import hashlib
import json
import os
import random
import socket
import socketserver
import struct
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

CHUNK = 1 << 16


def pattern(n, out):
    block = hashlib.sha256(b"virtax net-paths").digest() * (CHUNK // 32)
    while n > 0:
        piece = block[: min(n, CHUNK)]
        out.write(piece)
        n -= len(piece)


class Http(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def do_GET(self):
        if not self.path.startswith("/bytes/"):
            self.send_error(404)
            return
        n = int(self.path.split("/")[2])
        self.send_response(200)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Length", str(n))
        self.end_headers()
        try:
            pattern(n, self.wfile)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def do_PUT(self):
        n = int(self.headers.get("Content-Length", "0"))
        digest = hashlib.sha256()
        got = 0
        while got < n:
            piece = self.rfile.read(min(CHUNK, n - got))
            if not piece:
                break
            digest.update(piece)
            got += len(piece)
        body = f"{got} {digest.hexdigest()}\n".encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


class Echo(socketserver.StreamRequestHandler):
    def handle(self):
        try:
            for line in self.rfile:
                if line == b"peer\n":
                    line = f"peer {self.client_address[0]} {self.client_address[1]}\n".encode()
                self.wfile.write(line)
                self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass


class Threads(socketserver.ThreadingTCPServer):
    daemon_threads = True
    allow_reuse_address = True
    request_queue_size = 1024


def serve(args):
    ports = dict(zip(args[::2], args[1::2]))
    tcp = int(ports.get("--tcp", 7000))
    udp = int(ports.get("--udp", 7001))
    http = int(ports.get("--http", 8080))
    threading.Thread(target=Threads(("0.0.0.0", tcp), Echo).serve_forever, daemon=True).start()
    ThreadingHTTPServer.daemon_threads = True
    threading.Thread(target=ThreadingHTTPServer(("0.0.0.0", http), Http).serve_forever, daemon=True).start()
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.bind(("0.0.0.0", udp))
    while True:
        data, peer = s.recvfrom(65535)
        if data == b"peer":
            data = f"peer {peer[0]} {peer[1]}".encode()
        try:
            s.sendto(data, peer)
        except OSError:
            pass


def peer(host, port, kind):
    """The address the echo at HOST PORT sees this host's connection (tcp) or datagram (udp) come from."""
    try:
        if kind == "udp":
            s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            s.settimeout(3)
            for _ in range(3):
                s.sendto(b"peer", (host, int(port)))
                try:
                    said = s.recv(200).decode().split()
                    break
                except socket.timeout:
                    said = []
        else:
            with socket.create_connection((host, int(port)), timeout=5) as c:
                c.sendall(b"peer\n")
                said = c.makefile().readline().split()
        print(f"{said[1]} {said[2]}" if len(said) == 3 and said[0] == "peer" else "none -")
    except OSError as error:
        print(f"none {type(error).__name__}")


def cps(host, port, seconds):
    end = time.monotonic() + float(seconds)
    done = failed = 0
    while time.monotonic() < end:
        try:
            with socket.create_connection((host, int(port)), timeout=2) as c:
                c.sendall(b"x\n")
                if c.recv(16).startswith(b"x"):
                    done += 1
                else:
                    failed += 1
        except OSError:
            failed += 1
    print(f"cps {done / float(seconds):.0f} failed {failed}")


def hcps(url, seconds):
    import http.client
    import urllib.parse
    where = urllib.parse.urlsplit(url)
    end = time.monotonic() + float(seconds)
    done = failed = 0
    while time.monotonic() < end:
        try:
            c = http.client.HTTPSConnection(where.hostname, where.port or 443, timeout=5)
            c.request("GET", "/bytes/1")
            if c.getresponse().read() is not None:
                done += 1
            c.close()
        except (OSError, http.client.HTTPException):
            failed += 1
    print(f"cps {done / float(seconds):.0f} failed {failed}")


def keep(host, port, seconds):
    end = time.monotonic() + float(seconds)
    longest = 0.0
    lines = broke = 0
    c = None
    last = time.monotonic()
    while time.monotonic() < end:
        try:
            if c is None:
                c = socket.create_connection((host, int(port)), timeout=5)
                f = c.makefile("rb")
            c.sendall(b"%d\n" % lines)
            f.readline()
            now = time.monotonic()
            longest = max(longest, now - last)
            last = now
            lines += 1
        except OSError:
            broke += 1
            c = None
        time.sleep(0.05)
    print(f"silence {longest * 1000:.0f} lines {lines} broke {broke}")


def df(host, port):
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.setsockopt(socket.IPPROTO_IP, 10, 3)  # IP_MTU_DISCOVER = IP_PMTUDISC_PROBE: DF set, never fragmented here
    s.connect((host, int(port)))
    s.settimeout(0.4)

    def passes(payload):
        for _ in range(3):
            body = os.urandom(payload)
            try:
                s.send(body)
                while True:
                    if s.recv(65535) == body:
                        return True
            except OSError:
                continue
        return False

    sizes = list(range(472, 1472, 40)) + list(range(1400, 1501)) + [1600, 2000, 4000, 8000, 8972]
    results = {p: passes(p) for p in sorted(set(sizes))}
    passing = [p for p, ok in results.items() if ok]
    largest = max(passing) if passing else 0
    below_failed = sum(1 for p, ok in results.items() if p < largest and not ok)
    print(f"largest {largest + 28 if largest else 0} below_failed {below_failed}")


def question(name, ident):
    head = struct.pack(">HHHHHH", ident, 0x0100, 1, 0, 0, 0)
    labels = b"".join(bytes([len(part)]) + part.encode() for part in name.rstrip(".").split(".")) + b"\0"
    return head + labels + struct.pack(">HH", 1, 1)


def answers(reply):
    ident, flags, qd, an, _, _ = struct.unpack(">HHHHHH", reply[:12])
    kinds = []
    at = 12
    for _ in range(qd):
        while reply[at]:
            at += reply[at] + 1
        at += 5
    found = []
    for _ in range(an):
        if reply[at] & 0xC0 == 0xC0:
            at += 2
        else:
            while reply[at]:
                at += reply[at] + 1
            at += 1
        kind, _, _, length = struct.unpack(">HHIH", reply[at : at + 10])
        kinds.append(kind)
        at += 10
        if kind == 1 and length == 4:
            found.append(socket.inet_ntoa(reply[at : at + 4]))
        at += length
    return ident, flags & 0xF, found, kinds


def dns(server, name, want, seconds, rate="0", again="0"):
    """Questions for NAME to SERVER for SECONDS, at RATE a second (as fast as answered when 0), each waited for 1 s.
    With AGAIN 1 (a question that crosses the internet, where a datagram may be lost on the way), a question left
    unanswered is asked once more, and is unanswered only when that one is too; how many were asked again is said."""
    rate = float(rate) if rate else 0.0
    tries = 2 if again == "1" else 1
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.settimeout(1)
    end = time.monotonic() + float(seconds)
    began = time.monotonic()
    asked = answered = wrong = failed = asked_again = 0
    why = {}

    def reply_to(ident):
        s.sendto(question(name, ident), (server, 53))
        while True:
            reply, _ = s.recvfrom(4096)
            got, code, found, kinds = answers(reply)
            if got == ident:
                return code, found, kinds

    while time.monotonic() < end:
        if rate > 0:
            due = began + asked / rate
            if due > time.monotonic():
                time.sleep(due - time.monotonic())
        asked += 1
        replied = None
        for attempt in range(tries):
            asked_again += attempt
            try:
                replied = reply_to(random.randrange(65536))
                break
            except (OSError, struct.error, IndexError):
                continue
        if replied is None:
            failed += 1
            continue
        code, found, kinds = replied
        answered += 1
        key = "rcode%d:%s" % (code, ",".join(str(k) for k in kinds) or "empty")
        if want == "nxdomain":
            if found or code != 3:
                wrong += 1
                why[key] = why.get(key, 0) + 1
            continue
        if not found and want != "none":
            why[key] = why.get(key, 0) + 1
        if want == "none":
            wrong += 1 if found else 0
        elif want == "any":
            wrong += 0 if found else 1
        else:
            wrong += 0 if want in found else 1
    took = time.monotonic() - began
    said = ";".join(f"{k}={v}" for k, v in sorted(why.items()))
    label = "answered_as" if want == "nxdomain" else "without_address"
    print(f"rate {asked / took:.0f} answered {answered} wrong {wrong} failed {failed}"
          + (f" asked_again {asked_again}" if tries > 1 else "")
          + (f" {label} {said}" if why else ""))


def udp_errors():
    """This host's UDP datagrams dropped for a wrong checksum so far (Udp InCsumErrors of /proc/net/snmp)."""
    lines = [line.split() for line in open("/proc/net/snmp") if line.startswith("Udp:")]
    names, values = lines[0], lines[1]
    print(values[names.index("InCsumErrors")] if "InCsumErrors" in names else "-")


def txt_values(count, size):
    """The values of the large TXT record: COUNT of SIZE bytes each, each its own."""
    size = int(size)
    return [(f"{n:02d}-" + "abcdefghijklmnopqrstuvwxyz" * (size // 26 + 1))[:size] for n in range(int(count))]


def txt(count, size):
    for value in txt_values(count, size):
        print(value)


def tcp_txt(server, name, count, size):
    """Asks SERVER for NAME's TXT over TCP and reads the answer whole: its length as said, and its strings,
    in any order, those of txt_values. Says the answer's length, the strings, and whole yes or no."""
    want = sorted(txt_values(count, int(size)))
    ident = random.randrange(65536)
    head = struct.pack(">HHHHHH", ident, 0x0100, 1, 0, 0, 0)
    labels = b"".join(bytes([len(part)]) + part.encode() for part in name.rstrip(".").split(".")) + b"\0"
    asked = head + labels + struct.pack(">HH", 16, 1)
    try:
        s = socket.create_connection((server, 53), timeout=5)
        s.sendall(struct.pack(">H", len(asked)) + asked)
        said = b""
        while len(said) < 2:
            more = s.recv(2 - len(said))
            if not more:
                raise OSError("closed before the length")
            said += more
        length = struct.unpack(">H", said)[0]
        reply = b""
        while len(reply) < length:
            more = s.recv(length - len(reply))
            if not more:
                break
            reply += more
        s.close()
    except OSError as error:
        print(f"bytes 0 strings 0 whole no error {str(error).replace(' ', '_')}")
        return
    got = []
    try:
        _, flags, qd, an, _, _ = struct.unpack(">HHHHHH", reply[:12])
        at = 12
        for _ in range(qd):
            while reply[at]:
                at += reply[at] + 1
            at += 5
        for _ in range(an):
            if reply[at] & 0xC0 == 0xC0:
                at += 2
            else:
                while reply[at]:
                    at += reply[at] + 1
                at += 1
            kind, _, _, rdlength = struct.unpack(">HHIH", reply[at:at + 10])
            at += 10
            data = reply[at:at + rdlength]
            at += rdlength
            if kind == 16:
                n = 0
                while n < len(data):
                    got.append(data[n + 1:n + 1 + data[n]].decode())
                    n += 1 + data[n]
    except (struct.error, IndexError, UnicodeDecodeError):
        pass
    whole = len(reply) == length and sorted(got) == want
    print(f"bytes {len(reply)} of {length} strings {len(got)} of {len(want)} whole {'yes' if whole else 'no'}")


def iperf(path):
    with open(path) as f:
        said = json.load(f)
    if "error" in said:
        print(f"error {said['error']!r}".replace(" ", "_"))
        return
    end = said.get("end", {})
    udp = "sum" in end and "lost_packets" in end.get("sum", {})
    if udp:
        s = end["sum"]
        print(f"bps {s.get('bits_per_second', 0):.0f} bytes {s.get('bytes', 0)} retrans 0 segments 0 "
              f"lost {s.get('lost_packets', 0)} packets {s.get('packets', 0)}")
        return
    sent = end.get("sum_sent", {})
    received = end.get("sum_received", {})
    mss = said.get("start", {}).get("tcp_mss_default", 1448) or 1448
    sent_bytes = sent.get("bytes", 0)
    print(f"bps {received.get('bits_per_second', 0):.0f} bytes {received.get('bytes', 0)} "
          f"retrans {sent.get('retransmits', 0)} segments {max(1, sent_bytes // mss)} lost 0 packets 0")


def main():
    what, args = sys.argv[1], sys.argv[2:]
    if what == "serve":
        serve(args)
    elif what == "cps":
        cps(*args)
    elif what == "peer":
        peer(*args)
    elif what == "hcps":
        hcps(*args)
    elif what == "keep":
        keep(*args)
    elif what == "df":
        df(*args)
    elif what == "dns":
        dns(*args)
    elif what == "udp-errors":
        udp_errors()
    elif what == "txt":
        txt(*args)
    elif what == "tcp-txt":
        tcp_txt(*args)
    elif what == "pattern":
        pattern(int(args[0]), sys.stdout.buffer)
    elif what == "iperf":
        iperf(args[0])
    else:
        sys.exit(f"net-paths.py: no such probe {what}")


if __name__ == "__main__":
    main()
