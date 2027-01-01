"""A listener at ADDRESS:PORT that never answers: it takes no connection and its queue is full, so every connect
to it is dropped, not refused, as to a host that is there and silent. It lives until its standard input ends."""
import socket
import sys

address, port = sys.argv[1], int(sys.argv[2])
listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
listener.bind((address, port))
listener.listen(0)
filling = []
for _ in range(3):
    one = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    one.setblocking(False)
    one.connect_ex((address, port))
    filling.append(one)
print("listening", flush=True)
sys.stdin.read()
