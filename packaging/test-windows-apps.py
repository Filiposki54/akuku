"""Checks the Akuku camera in the ways common Windows apps open it. CI runs it on Windows runners.

usage: python packaging/test-windows-apps.py <dist> <tools>

<dist> holds AkukuSetup.exe. <tools> holds dshow-check-x64.exe and dshow-check-x86.exe, built
for this commit.

1. Installs Akuku, checks that it registered a 64-bit and a 32-bit camera, and lists the camera
   from a 64-bit and a 32-bit process. 32-bit apps, such as the 32-bit Discord, load only the
   32-bit camera.
2. With Akuku not running, as after a reboot, each kind of app gets the placeholder picture.
3. With colour bars fed in Akuku's place, DirectShow graphs ask for every pixel format at
   several sizes and frame rates and check the picture. Several graphs run at once, in one
   process and in a 64-bit and a 32-bit process together.
4. Headless Chrome and Firefox (which has its own DirectShow code, from WebRTC) open the camera
   with getUserMedia at several sizes, both at the same time, and check a real frame.
5. Uninstalls Akuku and checks that neither a 64-bit nor a 32-bit process lists the camera.

Writes PNGs of what each app received to camera-proof/ and ends with RESULT: PASS or FAIL.
"""

import base64
import http.server
import json
import os
import platform
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
import winreg
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent
PROOF = Path("camera-proof")
CAMERA_CATEGORY = "{860BB310-5D01-11d0-BD3B-00A0C911CE86}"


class Png:
    @staticmethod
    def write(path, width, height, rgb):
        rows = b"".join(b"\0" + rgb[y * width * 3:(y + 1) * width * 3] for y in range(height))
        chunk = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
        header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
        path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows, 6)) + chunk(b"IEND", b""))

    @staticmethod
    def from_ppm(ppm):
        data = ppm.read_bytes()
        magic, size, depth, pixels = data.split(b"\n", 3)
        width, height = map(int, size.split())
        Png.write(ppm.with_suffix(".png"), width, height, pixels)
        ppm.unlink()


class Results:
    def __init__(self):
        self.failures = []

    def check(self, ok, line, failure):
        print(line, flush=True)
        if not ok:
            self.failures.append(failure)


class Install:
    """Akuku installed into Program Files the way a user installs it."""

    def __init__(self, dist, work):
        self.dir = Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / "Akuku"
        setup = work / "AkukuSetup.exe"
        shutil.copy(dist / "AkukuSetup.exe", setup)
        code = subprocess.run([str(setup), "/S"]).returncode
        print(f"installer: exit={code}")

    VIEWS = {"64-bit": (winreg.KEY_WOW64_64KEY, "akuku-camera.dll"), "32-bit": (winreg.KEY_WOW64_32KEY, "akuku-camera32.dll")}

    def cameras(self, bits):
        """The Akuku cameras registered in one registry view, as {clsid: (dll path, has_filter_data)}."""
        view, _ = self.VIEWS[bits]
        found = {}
        for root in (winreg.HKEY_LOCAL_MACHINE, winreg.HKEY_CURRENT_USER):
            try:
                k = winreg.OpenKey(root, rf"Software\Classes\CLSID\{CAMERA_CATEGORY}\Instance", 0, winreg.KEY_READ | view)
            except FileNotFoundError:
                continue
            with k:
                for i in range(winreg.QueryInfoKey(k)[0]):
                    clsid = winreg.EnumKey(k, i)
                    with winreg.OpenKey(k, clsid) as inst:
                        try:
                            if winreg.QueryValueEx(inst, "FriendlyName")[0] != "Akuku":
                                continue
                        except FileNotFoundError:
                            continue
                        try:
                            fd = winreg.QueryValueEx(inst, "FilterData")[0]
                            has_fd = isinstance(fd, bytes) and len(fd) > 0
                        except FileNotFoundError:
                            has_fd = False
                    try:
                        with winreg.OpenKey(root, rf"Software\Classes\CLSID\{clsid}\InprocServer32", 0, winreg.KEY_READ | view) as server:
                            found[clsid] = (winreg.QueryValueEx(server, "")[0], has_fd)
                    except FileNotFoundError:
                        found[clsid] = (None, has_fd)
        return found

    def check_registered(self, results):
        machine_dir = Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / "Akuku"
        for bits, (_, dll) in self.VIEWS.items():
            found = self.cameras(bits)
            want = machine_dir / dll
            ok = len(found) == 1 and all(p is not None and Path(p) == want and want.exists() and has_fd for p, has_fd in found.values())
            shown = ", ".join(f"{c} -> {Path(p).name if p else 'no DLL'} (FilterData={has_fd})" for c, (p, has_fd) in found.items()) or "none"
            results.check(ok, f"{bits} camera registered by the installer: {shown}", f"installer did not register the {bits} camera with {dll} and FilterData")

    def uninstall(self):
        # The uninstaller copies itself to a temporary folder and returns before that copy is done.
        subprocess.run([str(self.dir / "uninstall.exe"), "/S"])
        end = time.time() + 60
        while time.time() < end and (self.unexpected_leftovers() or any(self.cameras(bits) for bits in self.VIEWS)):
            time.sleep(1)

    def remaining_files(self):
        if not self.dir.exists():
            return []
        return sorted(p.name for p in self.dir.iterdir())

    def unexpected_leftovers(self):
        """Files remaining in Program Files\\Akuku that are not locked camera DLLs renamed aside
        and scheduled for delete-on-reboot in PendingFileRenameOperations."""
        remaining = self.remaining_files()
        if not remaining:
            return []
        try:
            with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager") as k:
                pending = {re.sub(r"^\*\d+", "", p).lower() for p in winreg.QueryValueEx(k, "PendingFileRenameOperations")[0]}
        except FileNotFoundError:
            pending = set()
        bad = []
        for name in remaining:
            is_old_dll = (name.startswith("akuku-camera-") or name.startswith("akuku-camera32-")) and name.endswith(".old")
            scheduled = rf"\??\{self.dir / name}".lower() in pending
            if not (is_old_dll and scheduled):
                bad.append(name)
        return bad


class Check:
    """The DirectShow checker built for one architecture."""

    def __init__(self, tools, arch):
        self.exe = tools / f"dshow-check-{arch}.exe"

    def run(self, *args, timeout=120):
        proc = subprocess.run([str(self.exe), *args], capture_output=True, text=True, timeout=timeout)
        output = (proc.stdout + proc.stderr).strip()
        return proc.returncode == 0, output

    def start(self, *args):
        return subprocess.Popen([str(self.exe), *args], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)


class Server:
    """Serves the test page on localhost and collects each browser's result."""

    START_LIMIT = 180
    ASK_LIMIT = 60  # a Firefox that does not hang asked for the page within 16 s in 916 starts

    def __init__(self):
        page = (ROOT / "test-camera.html").read_bytes()
        self.round = []
        self.results = {}
        self.stages = {}
        self.lock = threading.Condition()
        owner = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                if not owner.stage(self.path, "page requested"):  # a dropped browser, or a favicon
                    self.send_error(404)
                    return
                owner.wait_for_round()
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.end_headers()
                self.wfile.write(page)

            def do_POST(self):
                body = self.rfile.read(int(self.headers["Content-Length"]))
                self.send_response(204)
                self.end_headers()
                if self.path.startswith("/stage?"):
                    owner.stage(self.path, body.decode())
                    return
                body = json.loads(body)
                with owner.lock:
                    owner.results[body["browser"]] = body
                    owner.lock.notify_all()

            def log_message(self, *args):
                pass

        self.httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def opened(self, browser):
        with self.lock:
            self.stages[browser] = [(time.monotonic(), "opened")]

    def stage(self, path, text):
        browser = urllib.parse.parse_qs(urllib.parse.urlsplit(path).query).get("browser", [None])[0]
        with self.lock:
            if browser not in self.stages:
                return False
            self.stages[browser].append((time.monotonic(), text))
            self.lock.notify_all()
            return True

    def timeline(self, browser):
        with self.lock:
            stages = list(self.stages[browser])
        return ", ".join(f"{text} {at - stages[0][0]:.1f} s" for at, text in stages[1:]) or "never asked for the page"

    def asked(self, browser):
        return len(self.stages.get(browser, [])) > 1

    def asked_or_dropped(self, browser):
        """False if the browser never asked for the page. It is then dropped under the same lock that
        records requests, so a request that comes later gets no page."""
        with self.lock:
            if self.lock.wait_for(lambda: self.asked(browser), self.ASK_LIMIT):
                return True
            del self.stages[browser]
            return False

    def wait_for_round(self):
        """Holds the page back until every browser of the round has asked for it. They then use the
        camera at the same time even when Firefox had to be started again. A browser that asks later
        than this limit still gets the page, but the others go first and the overlap check fails."""
        with self.lock:
            self.lock.wait_for(lambda: all(self.asked(n) for n in self.round), 2 * self.ASK_LIMIT)

    def url(self, browser, expect, sizes, hold, default_rate=False):
        url = f"http://127.0.0.1:{self.port}/?browser={browser}&expect={expect}&sizes={','.join(sizes)}&hold={hold}"
        return url + ("&rate=default" if default_rate else "")

    def loaded(self, browser):
        return browser in self.results or any(text == "page loaded" for _, text in self.stages[browser])

    def wait(self, names, timeout):
        """Each browser's result, or None. `timeout` is for the camera part and starts once every
        browser has loaded the page: on a fresh CI machine the first round, browser start included,
        took up to 55 s even when it passed."""
        with self.lock:
            if self.lock.wait_for(lambda: all(self.loaded(n) for n in names), self.START_LIMIT):
                self.lock.wait_for(lambda: all(n in self.results for n in names), timeout)
            return {n: self.results.pop(n, None) for n in names}


class Browser:
    """A headless browser with a fresh profile that may use the camera without asking."""

    PATHS = {
        "chrome": [r"C:\Program Files\Google\Chrome\Application\chrome.exe", r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe"],
        "firefox": [r"C:\Program Files\Mozilla Firefox\firefox.exe", r"C:\Program Files (x86)\Mozilla Firefox\firefox.exe"],
    }
    FIREFOX_PREFS = {
        "media.navigator.permission.disabled": True,
        "media.navigator.streams.fake": False,
        "permissions.default.camera": 1,
        "browser.shell.checkDefaultBrowser": False,
        "browser.aboutwelcome.enabled": False,
        "datareporting.policy.dataSubmissionEnabled": False,
        "toolkit.telemetry.reportingpolicy.firstRun": False,
        "media.autoplay.default": 0,
    }

    def __init__(self, kind, work):
        self.kind = kind
        self.exe = next((p for p in self.PATHS[kind] if Path(p).exists()), None)
        self.profile = Path(tempfile.mkdtemp(prefix=f"{kind}-", dir=work))
        self.name = self.profile.name  # new in each round, so a late message cannot count for the next one
        self.proc = None

    def version(self):
        if self.kind == "firefox":
            return subprocess.run([self.exe, "--version"], capture_output=True, text=True).stdout.strip()
        out = subprocess.run(["powershell", "-NoProfile", "-Command", f"(Get-Item '{self.exe}').VersionInfo.ProductVersion"], capture_output=True, text=True)
        return "Chrome " + out.stdout.strip()

    def open(self, url):
        if self.kind == "chrome":
            # In an elevated session Chrome starts a copy of itself without admin rights and
            # exits, so close() could not stop that copy and it kept running.
            # --do-not-de-elevate keeps it in this process.
            args = [self.exe, "--headless=new", "--do-not-de-elevate", "--use-fake-ui-for-media-stream", f"--user-data-dir={self.profile}",
                    "--no-first-run", "--no-default-browser-check", "--autoplay-policy=no-user-gesture-required", url]
        else:
            prefs = "".join(f'user_pref("{k}", {json.dumps(v)});\n' for k, v in self.FIREFOX_PREFS.items())
            (self.profile / "user.js").write_text(prefs)
            args = [self.exe, "--headless", "--no-remote", "--profile", str(self.profile), url]
        self.proc = subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def close(self):
        if self.proc:
            subprocess.run(["taskkill", "/F", "/T", "/PID", str(self.proc.pid)], capture_output=True)
            self.proc = None


class Run:
    def __init__(self, dist, tools):
        self.work = Path(tempfile.mkdtemp(prefix="akuku-apps-"))
        self.tools = tools
        self.results = Results()
        self.check64 = Check(tools, "x64")
        self.check32 = Check(tools, "x86")
        shutil.rmtree(PROOF, ignore_errors=True)
        PROOF.mkdir()
        print(f"windows: {platform.platform()}")
        Run.allow_camera()
        self.install = Install(dist, self.work)
        self.server = Server()
        self.restarted = False

    @staticmethod
    def allow_camera():
        """Windows 11 runners deny desktop apps the camera by default. The Media Foundation
        camera goes through that consent and the DirectShow one does not, so a browser that
        opens the Media Foundation camera first would fail. Allow it, on CI runners only."""
        if not os.environ.get("GITHUB_ACTIONS"):
            return
        key = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\webcam"
        for root, path in ((winreg.HKEY_CURRENT_USER, key), (winreg.HKEY_CURRENT_USER, key + r"\NonPackaged"), (winreg.HKEY_LOCAL_MACHINE, key)):
            with winreg.CreateKeyEx(root, path, 0, winreg.KEY_WRITE) as k:
                winreg.SetValueEx(k, "Value", 0, winreg.REG_SZ, "Allow")

    def grab(self, check, expect, seconds, *specs):
        ok, out = check.run("grab", expect, str(seconds), *specs, "--save", str(PROOF))
        self.results.check(ok, out, f"{check.exe.stem} {expect} {' '.join(specs)}")

    def browsers(self, kinds, expect, sizes, hold, default_rate=False):
        browsers = [Browser(k, self.work) for k in kinds]
        missing = [b for b in browsers if not b.exe]
        for b in missing:
            self.results.check(False, f"{b.kind}: not installed", f"{b.kind} missing")
        if missing:
            return

        def start(b):
            self.server.opened(b.name)
            b.open(self.server.url(b.name, expect, sizes, hold, default_rate))

        try:
            self.server.round = [b.name for b in browsers]
            for b in browsers:
                print(f"{b.kind}: {b.version()}", flush=True)
                start(b)
            for i, b in enumerate(browsers):
                # On CI runners about 1 Firefox start in 20 hangs before it opens any page, with or
                # without Akuku installed. The test may start it again once in the whole run, and only
                # then: a browser that asked for the page gets no second chance.
                if b.kind == "firefox" and not self.restarted and not self.server.asked_or_dropped(b.name):
                    self.restarted = True
                    print(f"::warning::RESTART: firefox ({expect}) never asked for the page in {self.server.ASK_LIMIT} s, starting it again, once", flush=True)
                    b.close()
                    browsers[i] = Browser("firefox", self.work)
                    self.server.round[i] = browsers[i].name
                    start(browsers[i])
            got = self.server.wait([b.name for b in browsers], timeout=60 + len(sizes) * hold * 2)
        finally:
            for b in browsers:
                b.close()
        for b in browsers:
            kind, result = b.kind, got[b.name]
            print(f"{kind} ({expect}) steps: {self.server.timeline(b.name)}", flush=True)
            if result is None:
                problem = "gave no result" if self.server.loaded(b.name) else f"did not load the page in {self.server.START_LIMIT} s"
                self.results.check(False, f"{kind} ({expect}): {problem}", f"{kind} {problem}")
                continue
            if "error" in result:
                self.results.check(False, f"{kind} ({expect}): {result['error']}; cameras: {result['cameras']}", f"{kind}: {result['error']}")
                continue
            for r in result["runs"]:
                png = r.pop("png", None)
                if png:
                    suffix = "-default-rate" if default_rate else ""
                    (PROOF / f"{kind}-{expect}-{r['asked']}{suffix}.png").write_bytes(base64.b64decode(png.split(",", 1)[1]))
                line = f"{kind} ({expect}) asked {r['asked']}: got {r.get('got')} (track {r.get('settings')}, received {r.get('received')} fps, painted {r.get('painted')} fps), {r['verdict']}"
                self.results.check(r["ok"], line, f"{kind} {expect} {r['asked']}: {r['verdict']}")
        return {b.kind: got[b.name] for b in browsers}

    def overlap(self, got):
        """How long Chrome and Firefox held the camera at the same time."""
        spans = {k: [(r["opened"], r["closed"]) for r in v["runs"] if "opened" in r] for k, v in got.items() if v and "runs" in v}
        both = sum(max(0, min(a1, b1) - max(a0, b0)) for a0, a1 in spans.get("chrome", []) for b0, b1 in spans.get("firefox", []))
        self.results.check(both >= 3000, f"chrome and firefox held the camera at the same time for {both / 1000:.1f} s", "browsers never overlapped")

    def main(self):
        r = self.results
        self.install.check_registered(r)
        for check in (self.check64, self.check32):
            ok, out = check.run("list")
            r.check(ok, out, f"{check.exe.stem} does not list Akuku with every format")

        print("--- Akuku not running (as after a reboot): every app gets the placeholder")
        self.grab(self.check64, "placeholder", 3, "YUY2:1280x720@30", "I420:640x480@15")
        self.grab(self.check32, "placeholder", 3, "RGB24:640x360@30")
        self.browsers(["chrome", "firefox"], "placeholder", ["1280x720"], 2)

        print("--- colour bars fed in Akuku's place")
        feeder = self.check64.start("feed", "900")
        time.sleep(2)
        try:
            for check in (self.check64, self.check32):
                self.grab(check, "bars", 3, "YUY2:1280x720@30", "YUY2:640x480@15")
                self.grab(check, "bars", 3, "I420:1920x1080@30", "I420:320x240@10")
                self.grab(check, "bars", 3, "NV12:1280x720@30", "NV12:640x360@60")
                self.grab(check, "bars", 3, "RGB24:640x480@30", "RGB24:1280x720@5")
                self.grab(check, "bars", 3, "RGB32:1280x720@30", "RGB32:848x480@24")

            print("--- a 64-bit and a 32-bit app at the same time")
            a = self.check64.start("grab", "bars", "4", "I420:1280x720@30")
            b = self.check32.start("grab", "bars", "4", "YUY2:640x480@30")
            for proc, name in ((a, "64-bit"), (b, "32-bit")):
                out = proc.communicate(timeout=60)[0].strip()
                r.check(proc.returncode == 0, out, f"{name} app alongside another")

            print("--- Chrome and Firefox at the same time")
            sizes = ["640x480", "1280x720", "1920x1080", "320x240"]
            got = self.browsers(["chrome", "firefox"], "bars", sizes, 3)
            if got:
                self.overlap(got)

            print("--- DirectShow default frame rate")
            self.browsers(["chrome"], "bars", ["1280x720"], 3, default_rate=True)

            print("--- DirectShow exact frame rates")
            self.browsers(
                ["chrome"],
                "bars",
                ["1280x720@30", "1920x1080@30", "1280x720@60", "1920x1080@60"],
                3,
            )
        finally:
            feeder.kill()

        print("--- after uninstall")
        self.install.uninstall()
        bad = self.install.unexpected_leftovers()
        remaining = self.install.remaining_files()
        if bad:
            try:
                with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager") as k:
                    pending = winreg.QueryValueEx(k, "PendingFileRenameOperations")[0]
            except FileNotFoundError:
                pending = []
            print(f"PendingFileRenameOperations: {pending!r}", flush=True)
        status = (
            "removed"
            if not remaining
            else f"scheduled .old only ({', '.join(remaining)})"
            if not bad
            else f"left behind ({', '.join(bad)})"
        )
        r.check(not bad, f"install folder after uninstall: {status}", f"uninstall left unexpected files: {', '.join(bad)}")
        for check, bits in ((self.check64, "64-bit"), (self.check32, "32-bit")):
            ok, out = check.run("list")
            r.check(not ok and '"Akuku"' not in out, out, f"{bits} apps still list Akuku after uninstall")
            r.check(not self.install.cameras(bits), f"{bits} registry view after uninstall: {self.install.cameras(bits) or 'clean'}", f"{bits} camera keys left after uninstall")
        for ppm in PROOF.glob("*.ppm"):
            Png.from_ppm(ppm)
        if r.failures:
            print("RESULT: FAIL: " + "; ".join(r.failures))
            return 1
        print("RESULT: PASS")
        return 0


if __name__ == "__main__":
    sys.exit(Run(Path(sys.argv[1]), Path(sys.argv[2])).main())
