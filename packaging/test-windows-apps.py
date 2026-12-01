"""Checks the Akuku camera in the ways common Windows apps open it. CI runs it on Windows runners.

usage: python packaging/test-windows-apps.py <dist> <tools>

<dist> holds AkukuSetup.exe. <tools> holds dshow-check-x64.exe, dshow-check-x86.exe and
akuku-camera32.dll, built for this commit.

1. Installs Akuku and lists the camera from a 64-bit and a 32-bit process.
2. With Akuku not running, as after a reboot, each kind of app gets the placeholder picture.
3. With colour bars fed in Akuku's place, DirectShow graphs ask for every pixel format at
   several sizes and frame rates and check the picture. Several graphs run at once, in one
   process and in a 64-bit and a 32-bit process together.
4. Headless Chrome and Firefox (which has its own DirectShow code, from WebRTC) open the camera
   with getUserMedia at several sizes, both at the same time, and check a real frame.

Writes PNGs of what each app received to camera-proof/ and ends with RESULT: PASS or FAIL.
"""

import base64
import http.server
import json
import os
import platform
import shutil
import struct
import subprocess
import sys
import tempfile
import threading
import time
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
    """Akuku installed the way a user installs it, into a scratch folder."""

    def __init__(self, dist, work):
        self.dir = work / "akuku"
        setup = work / "AkukuSetup.exe"
        shutil.copy(dist / "AkukuSetup.exe", setup)
        code = subprocess.run([str(setup), "/S", f"/D={self.dir}"]).returncode
        print(f"installer: exit={code}")

    def clsid(self):
        key = rf"Software\Classes\CLSID\{CAMERA_CATEGORY}\Instance"
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, key, 0, winreg.KEY_READ | winreg.KEY_WOW64_64KEY) as k:
            for i in range(winreg.QueryInfoKey(k)[0]):
                sub = winreg.EnumKey(k, i)
                with winreg.OpenKey(k, sub) as inst:
                    if winreg.QueryValueEx(inst, "FriendlyName")[0] == "Akuku":
                        return sub
        raise RuntimeError("the installer registered no Akuku camera")

    def ensure_32_bit(self, dll):
        """The 32-bit camera ships with the installer once the 32-bit registration lands; until
        then, register this commit's 32-bit build the same way so 32-bit apps load this code."""
        if (self.dir / "akuku-camera32.dll").exists():
            print("32-bit camera: registered by the installer")
            return
        clsid = self.clsid()
        target = self.dir / "akuku-camera32-ci.dll"
        shutil.copy(dll, target)
        view = winreg.KEY_WRITE | winreg.KEY_WOW64_32KEY
        server = winreg.CreateKeyEx(winreg.HKEY_CURRENT_USER, rf"Software\Classes\CLSID\{clsid}\InprocServer32", 0, view)
        winreg.SetValueEx(server, "", 0, winreg.REG_SZ, str(target))
        winreg.SetValueEx(server, "ThreadingModel", 0, winreg.REG_SZ, "Both")
        inst = winreg.CreateKeyEx(winreg.HKEY_CURRENT_USER, rf"Software\Classes\CLSID\{CAMERA_CATEGORY}\Instance\{clsid}", 0, view)
        winreg.SetValueEx(inst, "FriendlyName", 0, winreg.REG_SZ, "Akuku")
        winreg.SetValueEx(inst, "CLSID", 0, winreg.REG_SZ, clsid)
        print("32-bit camera: this installer has none yet, so the check registered this commit's 32-bit build")

    def uninstall(self):
        subprocess.run([str(self.dir / "uninstall.exe"), "/S"])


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

    def __init__(self):
        page = (ROOT / "test-windows-apps.html").read_bytes()
        self.results = {}
        self.lock = threading.Condition()
        owner = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.end_headers()
                self.wfile.write(page)

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                self.send_response(204)
                self.end_headers()
                with owner.lock:
                    owner.results[body["browser"]] = body
                    owner.lock.notify_all()

            def log_message(self, *args):
                pass

        self.httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def url(self, browser, expect, sizes, hold):
        return f"http://127.0.0.1:{self.port}/?browser={browser}&expect={expect}&sizes={','.join(sizes)}&hold={hold}"

    def wait(self, names, timeout):
        end = time.time() + timeout
        with self.lock:
            while not all(n in self.results for n in names) and time.time() < end:
                self.lock.wait(1)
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
        self.proc = None

    def version(self):
        if self.kind == "firefox":
            return subprocess.run([self.exe, "--version"], capture_output=True, text=True).stdout.strip()
        out = subprocess.run(["powershell", "-NoProfile", "-Command", f"(Get-Item '{self.exe}').VersionInfo.ProductVersion"], capture_output=True, text=True)
        return "Chrome " + out.stdout.strip()

    def open(self, url):
        if self.kind == "chrome":
            args = [self.exe, "--headless=new", "--use-fake-ui-for-media-stream", f"--user-data-dir={self.profile}",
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
        self.install = Install(dist, self.work)
        self.install.ensure_32_bit(tools / "akuku-camera32.dll")
        self.server = Server()

    def grab(self, check, expect, seconds, *specs):
        ok, out = check.run("grab", expect, str(seconds), *specs, "--save", str(PROOF))
        self.results.check(ok, out, f"{check.exe.stem} {expect} {' '.join(specs)}")

    def browsers(self, kinds, expect, sizes, hold):
        browsers = [Browser(k, self.work) for k in kinds]
        for b in browsers:
            if not b.exe:
                self.results.check(False, f"{b.kind}: not installed", f"{b.kind} missing")
                return
            print(f"{b.kind}: {b.version()}", flush=True)
            b.open(self.server.url(b.kind, expect, sizes, hold))
        got = self.server.wait(kinds, timeout=60 + len(sizes) * hold * 2)
        for b in browsers:
            b.close()
        for kind, result in got.items():
            if result is None:
                self.results.check(False, f"{kind} ({expect}): no result", f"{kind} gave no result")
                continue
            if "error" in result:
                self.results.check(False, f"{kind} ({expect}): {result['error']}; cameras: {result['cameras']}", f"{kind}: {result['error']}")
                continue
            for r in result["runs"]:
                png = r.pop("png", None)
                if png:
                    (PROOF / f"{kind}-{expect}-{r['asked']}.png").write_bytes(base64.b64decode(png.split(",", 1)[1]))
                line = f"{kind} ({expect}) asked {r['asked']}: got {r.get('got')} (track {r.get('settings')}, {r.get('fps')} fps), {r['verdict']}"
                self.results.check(r["ok"], line, f"{kind} {expect} {r['asked']}: {r['verdict']}")
        return got

    def overlap(self, got):
        """How long Chrome and Firefox held the camera at the same time."""
        spans = {k: [(r["opened"], r["closed"]) for r in v["runs"] if "opened" in r] for k, v in got.items() if v and "runs" in v}
        both = sum(max(0, min(a1, b1) - max(a0, b0)) for a0, a1 in spans.get("chrome", []) for b0, b1 in spans.get("firefox", []))
        self.results.check(both >= 3000, f"chrome and firefox held the camera at the same time for {both / 1000:.1f} s", "browsers never overlapped")

    def main(self):
        r = self.results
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
        finally:
            feeder.kill()

        self.install.uninstall()
        for ppm in PROOF.glob("*.ppm"):
            Png.from_ppm(ppm)
        if r.failures:
            print("RESULT: FAIL: " + "; ".join(r.failures))
            return 1
        print("RESULT: PASS")
        return 0


if __name__ == "__main__":
    sys.exit(Run(Path(sys.argv[1]), Path(sys.argv[2])).main())
