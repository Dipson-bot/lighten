"""Really updates an old build to a new one, with a release server on this computer instead of GitHub.

Offers three releases in turn: a damaged file, a version that closes right away, and a good one.
Usage: python tests/update.py <lighten>   (the profile it was built with is taken from its folder)
"""
import hashlib, http.server, json, os, pathlib, platform, shutil, subprocess, sys, tarfile, tempfile, threading, time, zipfile

project = pathlib.Path(__file__).resolve().parent.parent
built = pathlib.Path(sys.argv[1]).resolve()
system, arm = platform.system(), platform.machine().lower() in ("arm64", "aarch64")
FILE = {"Windows": "Lighten-Windows-x64.zip", "Darwin": "Lighten-Mac-Apple-Silicon.zip" if arm else "Lighten-Mac-Intel.zip", "Linux": "Lighten-Linux-arm64.tar.gz" if arm else "Lighten-Linux-x64.tar.gz"}[system]
home = pathlib.Path(os.path.realpath(tempfile.mkdtemp()))


def place(program, folder, version):
    """Puts a program into a folder in the form this system uses, and returns what an update replaces."""
    folder.mkdir()
    if system == "Darwin":
        source = home / f"mac-{version}"
        (source / "assets").mkdir(parents=True)
        for name in ("mac-app.sh", "icon.png"):
            shutil.copy(project / "assets" / name, source / "assets")
        (source / "Cargo.toml").write_text(f'version = "{version}"\n')
        subprocess.run([source / "assets/mac-app.sh", program, folder / "Lighten.app"], check=True)
        return folder / "Lighten.app"
    return pathlib.Path(shutil.copy(program, folder / ("Lighten.exe" if system == "Windows" else "lighten")))


def pack(folder):
    out = home / (folder.name + "-" + FILE)
    if system == "Darwin":
        subprocess.run(["ditto", "-c", "-k", "--keepParent", folder / "Lighten.app", out], check=True)
    elif system == "Windows":
        with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
            z.write(folder / "Lighten.exe", "Lighten.exe")
    else:
        with tarfile.open(out, "w:gz") as t:
            t.add(folder, arcname=".")
    return out.read_bytes()


def program(target):
    return target / "Contents/MacOS/lighten" if system == "Darwin" else target


def content(target):
    return hashlib.sha256(program(target).read_bytes()).hexdigest()


# The new version: the same source with another number. The libraries are built already.
source = home / "source"
shutil.copytree(project, source, ignore=shutil.ignore_patterns("target", "dist", ".git", "tests"))
manifest = source / "Cargo.toml"
manifest.write_text("\n".join('version = "9.9.9"' if line.startswith("version = ") else line for line in manifest.read_text().split("\n")))
installed = place(built, home / "installed", "0.0.1")
try:
    subprocess.run(["cargo", "build", "--offline", "--manifest-path", manifest, "--target-dir", built.parent.parent] + (["--release"] if built.parent.name == "release" else []), check=True, cwd=source)
    good = place(built, home / "good", "9.9.9")
finally:
    shutil.copy(program(installed), built)
# Passes the test start and then closes right away.
(home / "bad.rs").write_text('fn main() { if std::env::args().any(|a| a == "--self-test") { println!("lighten 9.9.8 works") } else { std::process::exit(1) } }')
stub = home / ("bad.exe" if system == "Windows" else "bad")
subprocess.run(["rustc", home / "bad.rs", "-o", stub], check=True)
place(stub, home / "broken", "9.9.8")

offer = {}
downloads = []


class Server(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/latest":
            body = json.dumps(offer["answer"]).encode()
        else:
            downloads.append(self.path)
            body = offer["file"]
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Server)
threading.Thread(target=server.serve_forever, daemon=True).start()
url = f"http://127.0.0.1:{server.server_port}"


def release(version, file, listed):
    asset = {"name": FILE, "size": len(file), "digest": "sha256:" + hashlib.sha256(listed).hexdigest(), "browser_download_url": f"{url}/files/v{version}/{FILE}"}
    offer.update(file=file, answer={"tag_name": "v" + version, "draft": False, "prerelease": False, "assets": [asset]})


out = home / "out"
data = home / "data"
(data / "Default").mkdir(parents=True)
(data / "Default/Preferences").write_text("{}")
(data / "Local State").write_text("{}")
env = dict(os.environ, LIGHTEN_OUTPUT=str(out), LIGHTEN_BROWSER=f"Chrome|none|{data}", LIGHTEN_UPDATE_SERVER=url)


def failed():
    try:
        return json.loads((out / "update.json").read_text())["failed"]
    except (OSError, ValueError, KeyError):
        return {}


def wait(what, check, seconds=90):
    end = time.time() + seconds
    while not check():
        assert time.time() < end, f"{what}: did not happen. {failed()} {os.listdir(installed.parent)}"
        time.sleep(0.2)
    print("ok:", what, flush=True)


def running():
    """The numbers of all processes of the installed copy."""
    path = str(program(installed))
    if system == "Windows":
        text = subprocess.run(["powershell", "-NoProfile", "-Command", f"Get-Process | Where-Object Path -eq '{path}' | ForEach-Object Id"], capture_output=True, text=True).stdout
    else:
        text = subprocess.run(["pgrep", "-f", path], capture_output=True, text=True).stdout
    return [int(n) for n in text.split()]


old, new = content(installed), content(good)
assert old != new
fine = pack(home / "good")
release("9.9.7", fine[:-1] + bytes([fine[-1] ^ 1]), fine)
app = subprocess.Popen([program(installed)], env=env)
try:
    wait("a damaged file is refused, and tried 3 times only", lambda: failed() == {"version": "9.9.7", "count": 3})
    count = len(downloads)
    time.sleep(6)
    assert len(downloads) == count == 3, downloads
    assert app.poll() is None and content(installed) == old

    broken = pack(home / "broken")
    release("9.9.8", broken, broken)
    wait("a version that closes right away is put back", lambda: failed().get("version") == "9.9.8")
    assert app.poll() is None and content(installed) == old, "the old version must go on"
    assert os.listdir(installed.parent) == [installed.name], os.listdir(installed.parent)

    release("9.9.9", fine, fine)
    wait("the old version ended for the new one", lambda: app.poll() == 0)
    wait("nothing is left over", lambda: os.listdir(installed.parent) == [installed.name] and not (out / "update").exists() and not list(out.glob("started-*")))
    assert content(installed) == new
    assert len(running()) == 1, "one new window is open"
    said = subprocess.run([program(installed), "--self-test"], env=env, capture_output=True, text=True).stdout.strip()
    assert said == "lighten 9.9.9 works", said
    count = len(downloads)
    time.sleep(6)
    assert len(downloads) == count and len(running()) == 1, "the newest version stays as it is"
    print("The old version updated itself to 9.9.9 and started it")
finally:
    if app.poll() is None:
        app.kill()
    for pid in running():
        os.kill(pid, 9)
    time.sleep(1)
    shutil.rmtree(home, ignore_errors=True)
