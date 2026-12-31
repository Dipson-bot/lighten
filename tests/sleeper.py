"""The whole promise in a real browser: adds the tab sleeper to 4 profiles at once, restarts the browser with its 13 tabs,
and checks that the memory goes down and stays down. Then undoes it.

Changes rules for the whole computer, so it runs only on a build server.
Usage: python tests/sleeper.py <lighten> <name> <browser program> [minutes,changed to,...]
"""
import http.server, json, os, pathlib, subprocess, sys, tempfile, threading, time, urllib.request

assert os.name == "nt" and os.environ.get("GITHUB_ACTIONS"), "only on GitHub's Windows computers"
lighten, name, browser = os.path.abspath(sys.argv[1]), sys.argv[2], sys.argv[3]
SLEEPER, PORT = "jhnleheckmknfcgijgkadoemagpecfol", 9333
times = (sys.argv[4] if len(sys.argv) > 4 else "5").split(",")
home = pathlib.Path(tempfile.mkdtemp())
data = home / "data"
folders = ["Default", "Profile 1", "Profile 2", "Profile 3"]
SCRIPT = b"<script>window.x=[];for(let i=0;i<100;i++){const a=new Uint8Array(1<<20);crypto.getRandomValues(a.subarray(0,65536));for(let j=65536;j<a.length;j+=64)a[j]=j*i;x.push(a)}fetch('/full'+location.pathname)</script>"
full = set()  # The pages that hold all their memory.


class Page(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.startswith("/full/"):
            full.add(self.path)
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        self.wfile.write(b"<title>t</title>" + SCRIPT)

    def log_message(self, *_):
        pass


web = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Page)
threading.Thread(target=web.serve_forever, daemon=True).start()
args = ["--no-first-run", "--no-default-browser-check", f"--remote-debugging-port={PORT}"]
env = dict(os.environ, LIGHTEN_BROWSER="|".join([name, browser, str(data), *args]), LIGHTEN_OUTPUT=str(home / "out"))


def run(*command):
    with open(home / "said.txt", "w+", encoding="utf-8") as said:
        code = subprocess.run([lighten, *command], env=env, stdout=said, stderr=said, timeout=400).returncode
        said.seek(0)
        print("$", *command, "\n" + said.read(), flush=True)
    assert code == 0, "lighten failed"


def ask(which):
    return json.load(urllib.request.urlopen(f"http://127.0.0.1:{PORT}/json/list{which}", timeout=5))


def measure(label):
    """The memory the browser holds. What Task Manager shows also falls when Windows only moves idle memory to the disk."""
    stem = pathlib.Path(browser).stem
    held, shown, count = map(int, subprocess.check_output(["powershell", "-NoProfile", "-Command", f"$p = Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter \"Name like '{stem}%'\"; '{{0}} {{1}} {{2}}' -f [int](($p | Measure-Object PrivateBytes -Sum).Sum/1MB), [int](($p | Measure-Object WorkingSetPrivate -Sum).Sum/1MB), $p.Count"], text=True).split())
    # Sleeping tabs stay in this list too, so it shows that no tab got lost.
    tabs = sum("127.0.0.1" in t["url"] for t in ask("?for_tab") if t["type"] == "tab")
    print(f"{label}: holds {held} MB, {shown} MB of it in fast memory, {count} processes, {tabs} tabs", flush=True)
    return held, tabs


def installed():
    return [f for f in folders if any((data / f / "Extensions" / SLEEPER).glob("*"))]


def wait(what, test, seconds=90):
    end = time.time() + seconds
    while not test():
        assert time.time() < end, f"{what}: {installed()}"
        time.sleep(1)
    print("ok:", what, flush=True)


for n, folder in enumerate(folders):
    urls = [f"http://127.0.0.1:{web.server_port}/p{n}t{t}" for t in range(3 if n < 3 else 4)]
    subprocess.Popen([browser, f"--user-data-dir={data}", *args, f"--profile-directory={folder}", *urls])
    time.sleep(5)
wait("every page is loaded", lambda: len(full) == 13, 180)
time.sleep(20)
before = measure("before")
assert before[1] == 13, before
# Like someone who used an older version: the settings are done already, and only the tab sleeper is missing.
run("--optimize")
measure("only the settings")
for minutes in times:
    run("--sleeper", minutes)
    wait(f"all profiles got the tab sleeper with {minutes} minutes", lambda: installed() == folders)
start, low = time.time(), 0
# The chosen time, and up to two minutes more until the tab sleeper looks again.
# Once the memory is down it must stay down.
while low < 5:
    time.sleep(60)
    minutes = (time.time() - start) / 60
    now = measure(f"after {minutes:.0f} minutes")
    if now[0] < before[0] * 0.6:
        low += 1
    else:
        assert not low, "the memory went up again"
        assert minutes < int(times[-1]) + 5, "the memory did not go down"
assert now[1] == 13, "tabs got lost"
run("--undo")
wait("the tab sleeper is gone after the undo", lambda: not installed())
print(f"{name}: {before[0]} MB before, {now[0]} MB after, and it stayed there")
