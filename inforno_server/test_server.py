"""Local release checks. No public domain or ACME order required."""
from contextlib import contextmanager
import gzip
import http.client
import os
from pathlib import Path
import re
import socket
import ssl
import subprocess
from tempfile import TemporaryDirectory
import time

binary = Path(__file__).resolve().parent / "target/release/inforno_server"


@contextmanager
def running(*args, directory):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    process = subprocess.Popen([binary, "--bind", "127.0.0.1", "--port", str(port), *args],
                               cwd=directory)
    try:
        for _ in range(100):
            if process.poll() is not None:
                raise RuntimeError("Server exited during startup")
            try:
                with socket.create_connection(("127.0.0.1", port), timeout=1):
                    break
            except OSError:
                time.sleep(0.05)
        else:
            raise TimeoutError("No listening socket")
        yield port
    finally:
        process.terminate()
        process.wait(timeout=10)


def check(port, context=None):
    if context:
        conn = http.client.HTTPSConnection("127.0.0.1", port, context=context, timeout=10)
    else:
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    conn.request("GET", "/")
    response = conn.getresponse()
    assert response.status == 200 and response.getheader("Cache-Control") == "no-cache"
    prefix = re.search(r'src="(assets/[0-9a-f]{24}/)app.js"', response.read().decode())[1]
    path = "/" + prefix + "inforno_web_bg.wasm"
    conn.request("GET", path, headers={"Accept-Encoding": "gzip"})
    response = conn.getresponse()
    assert response.getheader("Content-Type") == "application/wasm"
    assert response.getheader("Content-Encoding") == "gzip"
    assert "immutable" in response.getheader("Cache-Control")
    data = gzip.decompress(response.read())
    assert data.startswith(b"\0asm")
    conn.request("HEAD", path)
    response = conn.getresponse()
    assert int(response.getheader("Content-Length")) == len(data) and response.read() == b""
    for verb, route, code in [("GET", "/key.pem", 404), ("POST", "/", 405)]:
        conn.request(verb, route)
        response = conn.getresponse()
        assert response.status == code
        response.read()
    conn.close()


if __name__ == "__main__":
    with TemporaryDirectory() as directory:
        with running("--offline", directory=directory) as port:
            check(port)
        assert not os.listdir(directory)
        subprocess.run(["openssl", "req", "-x509", "-nodes", "-newkey", "ec",
                        "-pkeyopt", "ec_paramgen_curve:P-256", "-days", "3",
                        "-subj", "/CN=localhost", "-addext", "subjectAltName=IP:127.0.0.1",
                        "-keyout", "key.pem", "-out", "cert.pem"], cwd=directory, check=True)
        context = ssl.create_default_context(cafile=str(Path(directory) / "cert.pem"))
        with running("--cert", "cert.pem", "--key", "key.pem", directory=directory) as port:
            check(port, context)
    print("Offline HTTP and verified custom-port HTTPS passed.")
