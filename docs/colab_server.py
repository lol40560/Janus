"""Run on a Google Colab GPU runtime with: !python /content/colab_server.py

The process stays in the foreground. Stop the Colab cell or runtime to close
the tunnel. The printed Bearer key is required by the proxy.
"""

import hmac
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import platform
import re
import secrets
import shutil
import subprocess
import tempfile
import threading
import time
from urllib.error import HTTPError
from urllib.request import Request, urlopen


def detect_gpu():
    output = subprocess.check_output(
        ["nvidia-smi", "--query-gpu=name,memory.total", "--format=csv,noheader,nounits"],
        text=True,
    ).strip().splitlines()[0]
    name, vram_text = [part.strip() for part in output.split(",", 1)]
    return name, int(float(vram_text))


def default_model_for_vram(vram_mib):
    if vram_mib >= 38000:
        return "gemma3:27b"
    if vram_mib >= 20000:
        return "gemma3:12b"
    return "qwen2.5vl:7b"


TEXT_MODEL = (
    os.environ.get("JANUS_COLAB_TEXT_MODEL")
    or os.environ.get("JANUS_COLAB_MODEL")
    or os.environ.get("EDGE_RAIL_COLAB_TEXT_MODEL")
    or os.environ.get("EDGE_RAIL_COLAB_MODEL")
)
VISION_MODEL = (
    os.environ.get("JANUS_COLAB_VISION_MODEL")
    or os.environ.get("JANUS_COLAB_MODEL")
    or os.environ.get("EDGE_RAIL_COLAB_VISION_MODEL")
    or os.environ.get("EDGE_RAIL_COLAB_MODEL")
)
ALLOWED_MODELS = set()
OLLAMA_PORT = 11434
PROXY_PORT = 18080
API_KEY = secrets.token_urlsafe(32)
ALLOWED = {("GET", "/v1/models"), ("POST", "/v1/chat/completions")}


class Proxy(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        # Keep prompts and access credentials out of notebook logs.
        return

    def forward(self):
        if not hmac.compare_digest(
            self.headers.get("Authorization", ""), f"Bearer {API_KEY}"
        ):
            self.send_error(401, "A valid Bearer key is required")
            return
        if (self.command, self.path) not in ALLOWED:
            self.send_error(404)
            return

        payload = None
        if self.command == "POST":
            try:
                size = int(self.headers.get("Content-Length", "-1"))
                if not 0 < size <= 10 * 1024 * 1024:
                    self.send_error(413)
                    return
                payload = self.rfile.read(size)
                request = json.loads(payload)
                if not isinstance(request, dict) or request.get("model") not in ALLOWED_MODELS:
                    self.send_error(400, "Select the configured Ollama model")
                    return
                # Cloudflare Quick Tunnels buffer regular JSON and do not support SSE.
                request["stream"] = False
                payload = json.dumps(request).encode("utf-8")
            except (ValueError, TypeError):
                self.send_error(400, "Expected a JSON request")
                return

        upstream_request = Request(
            f"http://127.0.0.1:{OLLAMA_PORT}{self.path}",
            data=payload,
            headers={"Content-Type": "application/json"},
            method=self.command,
        )
        try:
            upstream = urlopen(upstream_request, timeout=150)
        except HTTPError as error:
            upstream = error
        except OSError:
            self.send_error(502, "Ollama is not responding")
            return
        with upstream:
            mime = upstream.headers.get("Content-Type", "application/json")
            try:
                body = upstream.read(2 * 1024 * 1024 + 1)
            except OSError:
                self.send_error(502, "Ollama did not finish the response")
                return
            if len(body) > 2 * 1024 * 1024:
                self.send_error(502, "Ollama returned too much data")
                return
            self.send_response(upstream.status)
            self.send_header("Content-Type", mime)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            try:
                self.wfile.write(body)
            except (BrokenPipeError, ConnectionResetError):
                return

    do_GET = forward
    do_POST = forward


def install_cloudflared(directory):
    existing = shutil.which("cloudflared")
    if existing:
        return existing
    arch = {"x86_64": "amd64", "aarch64": "arm64"}.get(platform.machine())
    if not arch:
        raise RuntimeError("Use a 64-bit Linux Colab runtime.")
    path = os.path.join(directory, "cloudflared")
    subprocess.run(
        ["curl", "-fL", "--retry", "2", "-o", path,
         f"https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-{arch}"],
        check=True,
    )
    os.chmod(path, 0o700)
    return path


def wait_for_ollama():
    for _ in range(60):
        try:
            with urlopen(f"http://127.0.0.1:{OLLAMA_PORT}/api/tags", timeout=2):
                return
        except OSError:
            time.sleep(1)
    raise RuntimeError("Ollama did not start. Check the runtime log.")


def main():
    gpu_name, vram_mib = detect_gpu()
    auto_model = default_model_for_vram(vram_mib)
    text_model = TEXT_MODEL or auto_model
    vision_model = VISION_MODEL or text_model
    models = list(dict.fromkeys([text_model, vision_model]))
    for model in models:
        ALLOWED_MODELS.add(model)
        ALLOWED_MODELS.add(model.removesuffix(":latest"))

    if not shutil.which("ollama"):
        if not shutil.which("zstd"):
            subprocess.run(["apt-get", "update", "-qq"], check=True)
            subprocess.run(["apt-get", "install", "-y", "-qq", "zstd"], check=True)
        installer = subprocess.check_output(["curl", "-fsSL", "https://ollama.com/install.sh"])
        subprocess.run(["sh"], input=installer, check=True)

    with tempfile.TemporaryDirectory(prefix="janus-colab-") as directory:
        cloudflared = install_cloudflared(directory)
        environment = {**os.environ, "OLLAMA_HOST": f"127.0.0.1:{OLLAMA_PORT}"}
        server = subprocess.Popen(["ollama", "serve"], env=environment)
        tunnel = None
        proxy = None
        try:
            wait_for_ollama()
            for model in models:
                subprocess.run(["ollama", "pull", model], env=environment, check=True)
            proxy = ThreadingHTTPServer(("127.0.0.1", PROXY_PORT), Proxy)
            threading.Thread(target=proxy.serve_forever, daemon=True).start()
            tunnel = subprocess.Popen(
                [cloudflared, "tunnel", "--url", f"http://127.0.0.1:{PROXY_PORT}"],
                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
            )
            announced = False
            for line in tunnel.stdout:
                match = re.search(r"https://[a-z0-9-]+\.trycloudflare\.com", line)
                if match and not announced:
                    announced = True
                    print(f"\nDetected GPU: {gpu_name} ({vram_mib} MiB)")
                    print(f"Janus Base URL: {match[0]}/v1")
                    print(f"API key: {API_KEY}")
                    print(f"Text model: {text_model}")
                    print(f"Vision model: {vision_model}")
                    print("Stop this Colab cell or disconnect the runtime when done to save Compute Units.\n", flush=True)
                if not announced:
                    print(line.rstrip())
            if not announced:
                raise RuntimeError("The temporary Cloudflare tunnel did not publish a URL.")
        finally:
            if tunnel and tunnel.poll() is None:
                tunnel.terminate()
            if proxy:
                proxy.shutdown()
                proxy.server_close()
            if server.poll() is None:
                server.terminate()


if __name__ == "__main__":
    main()
