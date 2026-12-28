#!/usr/bin/env python3
"""codemap on your own computer, so a repo URL can be opened directly.

    python codemap.py                                  start, then use Open dir or Open repo
    python codemap.py C:\\path\\to\\app                   start on a folder
    python codemap.py https://github.com/owner/repo    start on a repo (cloned with your own git login)
    python codemap.py https://huggingface.co/org/name  a Hugging Face model, dataset or Space (weights are not downloaded)
    python codemap.py user@server:/srv/app             a folder on a server, read over SSH with your keys

Keep codemap.html next to this file. It listens on 127.0.0.1 only. Press Ctrl+C to stop.
"""
import inspect, json, os, re, subprocess, sys, tempfile, webbrowser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

SKIP = {".git", ".ssh", ".aws", ".gnupg", "node_modules", "target", "dist", "build", "out", "vendor", ".venv", "venv", "__pycache__",
        ".next", ".gradle", ".idea", "coverage", "Pods", "obj"}
BINARY = re.compile(r"\.(png|jpe?g|gif|webp|ico|wav|mp3|mp4|mid|ttf|otf|woff2?|zip|gz|pdf|exe|dll|so|dylib|bin|class|jar|wasm)$", re.I)
SECRET = re.compile(r"(^|/)(\.env[^/]*|id_rsa|id_ed25519)$|\.(pem|key|pfx|p12)$|(^|/)(credentials|secrets?)(\.[a-z]+)?$", re.I)
URL = re.compile(r"^(https?://|ssh://|git@)[\w.@:/~+-]+$")
HOST = re.compile(r"^[A-Za-z0-9_][\w.-]*(@[A-Za-z0-9_][\w.-]*)?$")
REMOTE = re.compile(r"^((?:[\w.-]+@)?[\w.-]{2,}):([/~].*)$")  # server:/folder (a drive letter is one character)
TREE = re.compile(r"^(https://(?:github\.com/[\w.-]+/[\w.-]+|huggingface\.co/(?:(?:datasets|spaces)/)?[\w.-]+(?:/[\w.-]+)?))/tree/([\w.-]+)/?$")


def collect(root: Path):
    files, budget = [], 60_000_000
    for folder, dirs, names in os.walk(root):
        dirs[:] = sorted(d for d in dirs if d not in SKIP)
        for name in sorted(names):
            path = Path(folder, name)
            if path.is_symlink() or not path.is_file():
                continue
            rel = path.relative_to(root).as_posix()
            size = path.stat().st_size
            entry = {"p": rel, "size": size}
            if not BINARY.search(rel) and not SECRET.search(rel) and size < 600_000 and budget > 0:
                try:
                    entry["text"] = path.read_text("utf-8", errors="replace")
                    budget -= size
                except OSError:
                    pass
            files.append(entry)
            if len(files) >= 20000:
                return files
    return files


def open_server(host: str, folder: str, port: str = ""):
    """Reads a folder on a server: the same walk as above, run there by its own Python 3, sent over SSH."""
    if not HOST.match(host) or not folder or (port and not port.isdigit()):
        raise ValueError("give the server as user@host and a folder path")
    script = "\n".join([
        "import json, os, re, sys", "from pathlib import Path", f"SKIP = {SKIP!r}",
        f"BINARY = re.compile({BINARY.pattern!r}, re.I)", f"SECRET = re.compile({SECRET.pattern!r}, re.I)",
        inspect.getsource(collect).replace("(root: Path)", "(root)"),
        f"root = Path({folder!r}).expanduser().resolve()",
        "if not root.is_dir(): sys.exit('no such folder on the server: ' + str(root))",
        "sys.stdout.write(json.dumps({'name': root.name or 'root', 'files': collect(root)}))", ""])
    command = ["ssh", "-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=20", *(["-p", port] if port else []), "--", host, "python3", "-"]
    done = subprocess.run(command, input=script, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=600)
    if done.returncode:
        error = done.stderr.strip().splitlines()[-1] if done.stderr.strip() else "ssh failed"
        if "Host key verification" in error:
            error += " Connect once with ssh in a terminal to accept the server's key."
        raise ValueError(error)
    return json.loads(done.stdout)


def open_target(target: str):
    if target.startswith("hf:"):
        target = "https://huggingface.co/" + target[3:]
    if re.match(r"^(github\.com|huggingface\.co)/", target):
        target = "https://" + target
    if URL.match(target):
        target, branch = target.rstrip("/"), []
        tree = TREE.match(target)
        if tree:
            target, branch = tree[1], ["--branch", tree[2]]
        name = target.split("/")[-1].split(":")[-1]
        name = (name[:-4] if name.endswith(".git") else name) or "repo"
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp, "repo")
            done = subprocess.run(["git", "clone", "--depth", "1", *branch, "--", target, str(dest)], capture_output=True, text=True,
                                  env={**os.environ, "GIT_TERMINAL_PROMPT": "0", "GIT_LFS_SKIP_SMUDGE": "1"}, timeout=600)
            if done.returncode:
                raise ValueError(done.stderr.strip().splitlines()[-1] if done.stderr.strip() else "git clone failed")
            return {"name": name, "files": collect(dest)}
    remote = REMOTE.match(target)
    if remote and not Path(target).exists():
        return open_server(remote[1], remote[2])
    root = Path(target).expanduser().resolve()
    if not root.is_dir():
        raise ValueError(f"not a folder or repo URL: {target}")
    return {"name": root.name or "root", "files": collect(root)}


def main():
    target = sys.argv[1] if len(sys.argv) > 1 else ""
    page = Path(__file__).with_name("codemap.html").read_bytes()

    class Handler(BaseHTTPRequestHandler):
        def reply(self, code, body, kind="application/json"):
            data = body if isinstance(body, bytes) else json.dumps(body).encode()
            self.send_response(code)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def allowed(self):  # only this page may ask: right host name, and a header other sites cannot send
            return self.headers.get("Host") == f"127.0.0.1:{self.server.server_port}" and self.headers.get("X-Codemap") == "1"

        def do_GET(self):
            if self.path == "/":
                return self.reply(200, page, "text/html; charset=utf-8")
            if not self.allowed():
                return self.reply(403, {"error": "refused"})
            if self.path == "/api/ping":
                return self.reply(200, {"target": target})
            if self.path == "/api/initial" and target:
                return self.work(lambda: open_target(target))
            self.reply(404, {"error": "not found"})

        def do_POST(self):
            if not self.allowed() or self.path != "/api/repo":
                return self.reply(403, {"error": "refused"})
            body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0)) or 0) or b"{}")
            ssh = body.get("ssh")
            if ssh:
                return self.work(lambda: open_server(str(ssh.get("host", "")), str(ssh.get("path", "")), str(ssh.get("port", ""))))
            url = str(body.get("url", ""))
            if re.match(r"^[\w.-]+/[\w.-]+$", url):
                url = "https://github.com/" + url  # owner/repo
            if not re.match(r"^(hf:|github\.com/|huggingface\.co/)", url) and not URL.match(url):
                return self.reply(400, {"error": "use a GitHub, Hugging Face or git URL"})
            self.work(lambda: open_target(url))

        def work(self, what):
            try:
                self.reply(200, what())
            except Exception as error:  # shown in the page
                self.reply(400, {"error": str(error)})

        def log_message(self, *args):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", int(os.environ.get("CODEMAP_PORT", 0))), Handler)
    address = f"http://127.0.0.1:{server.server_port}/"
    print(f"codemap is running at {address}  (Ctrl+C to stop)", flush=True)
    if not os.environ.get("CODEMAP_NO_BROWSER"):
        webbrowser.open(address)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
