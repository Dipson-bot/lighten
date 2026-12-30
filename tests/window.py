"""Opens the window on made-up data of a browser with two profiles, measures it, and takes a picture.

Usage: python tests/window.py <lighten> <picture.png>
"""
import json, os, pathlib, platform, shutil, subprocess, sys, tempfile, time

program, picture = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
home = pathlib.Path(os.path.realpath(tempfile.mkdtemp()))
data = home / "data"
for folder in ("Default", "Profile 1"):
    (data / folder).mkdir(parents=True)
    (data / folder / "Preferences").write_text("{}")
(data / "Local State").write_text(json.dumps({"profile": {"info_cache": {"Default": {"name": "Me"}, "Profile 1": {"name": "Work"}}}}))
env = dict(os.environ, LIGHTEN_OUTPUT=str(home / "out"), LIGHTEN_BROWSER=f"Chrome|none|{data}")

app = subprocess.Popen([program], env=env, stderr=subprocess.PIPE)
time.sleep(8)
assert app.poll() is None, "the window closed: " + app.stderr.read().decode(errors="replace")


def usage():
    """Memory in MB and processor seconds used so far."""
    if platform.system() == "Windows":
        out = subprocess.check_output(["powershell", "-NoProfile", "-Command", f"$p=Get-Process -Id {app.pid}; '{{0}} {{1}}' -f [int]($p.WorkingSet64/1MB), $p.TotalProcessorTime.TotalSeconds.ToString([cultureinfo]::InvariantCulture)"], text=True).split()
        return float(out[0]), float(out[1])
    rss, clock = subprocess.check_output(["ps", "-o", "rss=,time=", "-p", str(app.pid)], text=True).split()
    seconds = 0.0
    for part in clock.replace("-", ":").split(":"):
        seconds = seconds * 60 + float(part)
    return float(rss) / 1024, seconds


if platform.system() == "Darwin":
    subprocess.run(["screencapture", "-x", picture])
elif platform.system() == "Linux":
    subprocess.run(["import", "-window", "root", picture], check=True)
else:
    subprocess.run(["powershell", "-NoProfile", "-Command", "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; $b=[Windows.Forms.Screen]::PrimaryScreen.Bounds; $i=New-Object Drawing.Bitmap $b.Width,$b.Height; [Drawing.Graphics]::FromImage($i).CopyFromScreen(0,0,0,0,$i.Size); $i.Save('" + picture + "')"], check=True)
_, start = usage()
time.sleep(20)
memory, end = usage()
print(f"{platform.system()} {platform.machine()}: {memory:.0f} MB of memory, {(end - start) / 20 * 100:.1f}% of one processor core while idle")
alive = app.poll() is None
app.kill()
assert alive, "the window closed by itself"
assert memory < 120 and (end - start) / 20 < 0.05, "uses more than it should"
time.sleep(1)
shutil.rmtree(home, ignore_errors=True)
