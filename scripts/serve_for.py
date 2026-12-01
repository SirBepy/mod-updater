"""Serves a folder on 127.0.0.1 for a fixed number of seconds, then exits by itself.

    python scripts/serve_for.py <dir> <port> <seconds>

Self-terminating so a forgotten test server never lingers.
"""
import functools
import http.server
import sys
import threading


def main() -> None:
    directory, port, seconds = sys.argv[1], int(sys.argv[2]), float(sys.argv[3])
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=directory)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", port), handler)
    threading.Timer(seconds, server.shutdown).start()
    server.serve_forever()


if __name__ == "__main__":
    main()
