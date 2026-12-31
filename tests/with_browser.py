"""Lightens a real browser with 4 profiles and 13 tabs, checks that every tab comes back, and undoes it.

Usage: python tests/with_browser.py <lighten> <name> <browser program> [extra browser arguments...]
Uses its own data folder. The user's browser is not touched.
"""
import collections, http.server, json, os, pathlib, shutil, socket, subprocess, sys, tempfile, threading, time, urllib.request

lighten, name, browser, extra = os.path.abspath(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4:]
# Browsers from the snap store may only use the home folder.
home = pathlib.Path(os.path.realpath(tempfile.mkdtemp(prefix="lighten-", dir=pathlib.Path.home() if browser.startswith("/snap/") else None)))
data = home / "data"


class Page(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        self.wfile.write(f"<title>{self.path}</title><h1>{self.path}</h1>".encode())

    def log_message(self, *_):
        pass


class Web(http.server.ThreadingHTTPServer):
    def handle_error(self, *_):
        pass  # The browser drops connections when it closes.


web = Web(("127.0.0.1", 0), Page)
with socket.socket() as free:
    free.bind(("127.0.0.1", 0))
    PORT = free.getsockname()[1]
threading.Thread(target=web.serve_forever, daemon=True).start()
args = ["--no-first-run", "--no-default-browser-check", f"--remote-debugging-port={PORT}", *extra]
env = dict(os.environ, LIGHTEN_BROWSER="|".join([name, browser, str(data), *args]), LIGHTEN_OUTPUT=str(home / "out"))


def tabs():
    """The loaded test pages, and how many tabs there are. Browsers may reopen a tab without loading it yet."""
    try:
        ask = lambda which: json.load(urllib.request.urlopen(f"http://127.0.0.1:{PORT}/json/list{which}", timeout=3))
        pages, all_tabs = ask(""), ask("?for_tab")
    except OSError:
        return None
    return collections.Counter(p["url"].rsplit("/", 1)[1] for p in pages if p["type"] == "page" and "127.0.0.1" in p["url"]), sum(t["type"] == "tab" for t in all_tabs)


def all_back():
    now = tabs()
    # At least the front tab of each of the 4 windows is loaded, and none is there twice.
    return now and now[1] == 13 and len(now[0]) >= 4 and now[0] <= opened


def wait(what, test, seconds=40):
    end = time.time() + seconds
    while not test():
        assert time.time() < end, f"{what}: {tabs()}"
        time.sleep(0.5)


def run(*command):
    # A file, because a reopened browser would hold a pipe open for as long as it runs.
    with open(home / "said.txt", "w+", encoding="utf-8") as said:
        code = subprocess.run([lighten, *command], env=env, stdout=said, stderr=said, timeout=150).returncode
        said.seek(0)
        text = said.read()
    print("$", *command, "\n" + text, flush=True)
    if code and os.name != "nt":
        print("\n".join(line[:200] for line in subprocess.check_output(["ps", "-axo", "pid,ppid,stat,args"], text=True).split("\n") if str(data) in line or "defunct" in line or "hrom" in line))
        print([(p.name, os.path.islink(p) and os.readlink(p)) for p in data.glob("Singleton*")], flush=True)
    assert code == 0, "lighten failed"
    return text


def value(file, key):
    v = json.loads((data / file).read_text(encoding="utf-8"))
    for part in key.split("."):
        v = v.get(part) if isinstance(v, dict) else None
    return v


opened = collections.Counter()
for n, count in enumerate([3, 3, 3, 4]):
    urls = [f"http://127.0.0.1:{web.server_port}/p{n}t{t}" for t in range(count)]
    opened.update(u.rsplit("/", 1)[1] for u in urls)
    folder = "Default" if n == 0 else f"Profile {n}"
    subprocess.Popen([browser, f"--user-data-dir={data}", *args, f"--profile-directory={folder}", *urls], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    wait(f"profile {n} did not open", lambda: (tabs() or [None])[0] == opened)
time.sleep(12)  # The browser writes its profile list with a delay.
try:
    MODE, CAST = "performance_tuning.high_efficiency_mode.aggressiveness", "media_router.enable_media_router"
    before = value("Local State", MODE)
    assert "Running" in run("--check")
    run("--optimize", "--more")
    wait("tabs missing after the change", all_back)
    if name != "Edge":
        assert value("Local State", MODE) == 2
    for folder in ("Default", "Profile 1", "Profile 2", "Profile 3"):
        assert value(f"{folder}/Preferences", CAST) is False, folder
    assert "already set up" in run("--optimize", "--more")
    run("--undo")
    wait("tabs missing after the undo", all_back)
    time.sleep(12)
    assert value("Local State", MODE) == before
    assert value("Default/Preferences", CAST) is not False
    assert "nothing to undo" in run("--undo")
    print(f"{name}: 4 profiles and 13 tabs came back twice, settings kept and undone")
finally:
    # Only programs that use the test's own folder.
    if os.name == "nt":
        subprocess.run(["powershell", "-NoProfile", "-Command", f"Get-CimInstance Win32_Process | ? {{ $_.CommandLine -like '*{data}*' -and $_.Name -ne 'powershell.exe' -and $_.Name -notlike 'python*' }} | % {{ Stop-Process -Id $_.ProcessId -Force -EA 0 }}"])
    else:
        subprocess.run(["pkill", "-f", f"user-data-dir={data}"])
    time.sleep(2)
    shutil.rmtree(home, ignore_errors=True)
