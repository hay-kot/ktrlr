#!/usr/bin/env python3
"""Runs distribution/install.ps1 against a made-up release folder.

On Windows (the release-platforms windows job) it runs Windows PowerShell with the real curl.exe and tar.exe on
file:// releases. Elsewhere it runs pwsh with shims for curl.exe and tar.exe, which also turn the script's
Windows paths (C:\\...\\latest.json) into ones the shell can open. Without either PowerShell it skips.
"""
import hashlib
import io
import os
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "distribution/install.ps1"
WINDOWS = os.name == "nt"
SHELL = shutil.which("powershell") if WINDOWS else shutil.which("pwsh")

# Turns `a\b` arguments into `a/b`: the script builds Windows paths with backslashes.
UNIX_PATH = 'fix() { printf "%s" "$1" | tr "\\\\" "/"; }'


@unittest.skipUnless(SHELL, "needs powershell (Windows) or pwsh")
class InstallPs1Tests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.releases = self.tmp / "releases"
        (self.releases / "download/channels").mkdir(parents=True)
        self.local = self.tmp / "local"
        self.local.mkdir()
        self.config = self.tmp / "config"
        self.home = self.tmp / "home"
        self.home.mkdir()
        self.app = self.local / "Programs/ktrlr"
        self.calls = self.tmp / "curl.log"
        self.env = dict(os.environ, LOCALAPPDATA=str(self.local), XDG_CONFIG_HOME=str(self.config),
                        USERPROFILE=str(self.home), KTRLR_INSTALL_SKIP_SYSTEM="1", PROCESSOR_ARCHITECTURE="AMD64")
        for name in ("KTRLR_CHANNEL", "PROCESSOR_ARCHITEW6432"):
            self.env.pop(name, None)
        if WINDOWS:
            self.env["KTRLR_RELEASES_URL"] = self.releases.as_uri()
        else:
            self.env["KTRLR_RELEASES_URL"] = "https://releases.test"
            self.shims()

    def shims(self):
        bin_dir = self.tmp / "bin"
        bin_dir.mkdir()
        system32 = self.tmp / "sysroot/System32"
        system32.mkdir(parents=True)
        self.env["SystemRoot"] = str(self.tmp / "sysroot")
        self.env["PATH"] = f"{bin_dir}{os.pathsep}{self.env['PATH']}"
        (self.tmp / "flaky").write_text("0")
        curl = bin_dir / "curl.exe"
        curl.write_text(f'''#!/bin/sh
{UNIX_PATH}
url=; out=; prev=
for a; do
  if [ "$prev" = -o ]; then out=$(fix "$a"); else case $a in -*) ;; *) url=$a ;; esac; fi
  prev=$a
done
echo "$url" >> "{self.calls}"
case $url in
  */download/channels/*)
    fails=$(cat "{self.tmp}/flaky")
    if [ "$fails" -gt 0 ]; then echo $((fails - 1)) > "{self.tmp}/flaky"; exit 22; fi ;;
esac
file="{self.releases}/${{url#https://releases.test/}}"
[ -f "$file" ] || exit 22
cp "$file" "$out"
''')
        curl.chmod(0o755)
        tar = system32 / "tar.exe"
        tar.write_text(f'''#!/bin/sh
{UNIX_PATH}
set -- $(for a; do fix "$a"; echo; done)
exec tar "$@"
''')
        tar.chmod(0o755)
        # pwsh keeps the backslash of "System32\\tar.exe" in the name it runs.
        os.symlink(tar, self.tmp / "sysroot" / "System32\\tar.exe")

    def release(self, channel, version, marker):
        """Publishes `channel` at `version`; its ktrlr.exe holds `marker`."""
        payload = io.BytesIO()
        with tarfile.open(fileobj=payload, mode="w:gz") as tar:
            for name, data in (("ktrlr/ktrlr.exe", marker.encode()), ("ktrlr/ktrl.exe", b"not run")):
                info = tarfile.TarInfo(name)
                info.size = len(data)
                tar.addfile(info, io.BytesIO(data))
        archive = self.releases / f"download/v{version}/ktrlr-windows-x86_64.tar.gz"
        archive.parent.mkdir(parents=True, exist_ok=True)
        archive.write_bytes(payload.getvalue())
        url = archive.as_uri() if WINDOWS else f"https://releases.test/download/v{version}/ktrlr-windows-x86_64.tar.gz"
        sha = hashlib.sha256(payload.getvalue()).hexdigest()
        (self.releases / f"download/channels/{channel}.json").write_text(
            '{"version":"%s","targets":{"windows-x86_64":{"url":"%s","sha256":"%s"}}}' % (version, url, sha))

    def installed(self, version):
        """An app already in place whose ktrl.exe says `version`."""
        self.app.mkdir(parents=True)
        (self.app / "ktrlr.exe").write_text("old app")
        ktrl = self.app / "ktrl.exe"
        if WINDOWS:
            built = os.environ.get("KTRL_EXE")
            if not built:
                self.skipTest("set KTRL_EXE to a built ktrl.exe to test the version check on Windows")
            shutil.copy(built, ktrl)
            return subprocess.run([str(ktrl), "--version"], capture_output=True, text=True, check=True).stdout.split()[1]
        ktrl.write_text(f"#!/bin/sh\necho ktrl {version}\n")
        ktrl.chmod(0o755)
        return version

    def run_file(self, *args):
        argv = [SHELL, "-NoProfile", "-NonInteractive"]
        if WINDOWS:
            argv += ["-ExecutionPolicy", "Bypass"]
        return subprocess.run(argv + ["-File", str(SCRIPT), *args], env=self.env, capture_output=True, text=True, check=False)

    def run_piped(self, channel):
        """As `irm ... | iex`, which passes no arguments: the channel comes from KTRLR_CHANNEL."""
        env = dict(self.env, KTRLR_CHANNEL=channel)
        command = f"Get-Content -Raw '{SCRIPT}' | Invoke-Expression"
        return subprocess.run([SHELL, "-NoProfile", "-NonInteractive", "-Command", command], env=env, capture_output=True, text=True, check=False)

    def app_marker(self):
        return (self.app / "ktrlr.exe").read_text()

    def manifests_read(self):
        return [line.rsplit("/", 1)[1] for line in self.calls.read_text().splitlines() if "/channels/" in line]

    def test_stable_by_default_and_no_channel_written(self):
        self.release("stable", "1.0.0", "stable app")
        self.release("dev", "2.0.0", "dev app")
        result = self.run_file()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.app_marker(), "stable app")
        self.assertFalse(self.config.exists(), "the app settles its own channel")

    def test_dev_while_nothing_is_stable(self):
        self.release("dev", "2.0.0", "dev app")
        result = self.run_file()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("No Stable release", result.stdout)
        self.assertEqual(self.app_marker(), "dev app")
        self.assertFalse(self.config.exists())

    def test_a_picked_stable_never_falls_back(self):
        self.release("dev", "2.0.0", "dev app")
        result = self.run_file("-Channel", "stable")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("cannot read the stable channel", result.stdout + result.stderr)
        self.assertFalse(self.app.exists())

    def test_a_picked_channel_goes_only_into_new_files(self):
        self.release("dev", "2.0.0", "dev app")
        (self.config / "ktrlr").mkdir(parents=True)
        (self.config / "ktrlr/settings.json").write_text('{"theme": "mine"}')
        result = self.run_file("-Channel", "Dev")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.app_marker(), "dev app")
        self.assertEqual((self.config / "ktrlr/settings.json").read_text(), '{"theme": "mine"}')
        self.assertIn("settings.json exists", result.stdout)
        daemon = (self.config / "ktrlr/daemon.json").read_bytes()
        self.assertFalse(daemon.startswith(b"\xef\xbb\xbf"), "serde_json refuses a BOM")
        self.assertIn(b'"channel": "dev"', daemon)

    def test_the_piped_one_liner_reads_the_channel_from_the_environment(self):
        self.release("stable", "1.0.0", "stable app")
        self.release("dev", "2.0.0", "dev app")
        result = self.run_piped("dev")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.app_marker(), "dev app")

    def test_an_unknown_channel_stops_before_any_download(self):
        result = self.run_file("-Channel", "beta")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("no channel beta", result.stdout + result.stderr)
        self.assertFalse(self.calls.exists())

    def test_a_newer_installed_app_stays(self):
        version = self.installed("1.5.0")
        major = int(version.split(".")[0])
        self.release("stable", f"{max(major - 1, 0)}.0.0" if major else "0.0.0", "stable app")
        result = self.run_file()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("nothing changed", result.stdout)
        self.assertEqual(self.app_marker(), "old app")

    def test_an_older_installed_app_is_replaced(self):
        self.installed("1.5.0")
        self.release("stable", "999.0.0", "stable app")
        result = self.run_file()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.app_marker(), "stable app")

    @unittest.skipIf(WINDOWS, "the shim makes the first manifest fetch fail")
    def test_the_manifest_fetch_is_retried_once(self):
        self.release("stable", "1.0.0", "stable app")
        (self.tmp / "flaky").write_text("1")
        result = self.run_file()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.manifests_read(), ["stable.json", "stable.json"])
        self.assertEqual(self.app_marker(), "stable app")

    @unittest.skipUnless(WINDOWS and os.environ.get("CI"), "writes the Start menu and the user PATH")
    def test_a_real_install_adds_the_start_menu_entry_and_the_path(self):
        self.release("stable", "1.0.0", "stable app")
        self.env.pop("KTRLR_INSTALL_SKIP_SYSTEM")
        # Windows finds the Start menu from the real profile: a made-up USERPROFILE leaves it empty.
        self.env["USERPROFILE"] = os.environ["USERPROFILE"]
        result = self.run_file()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        menu = Path(os.environ["APPDATA"]) / "Microsoft/Windows/Start Menu/Programs/Ktrlr.lnk"
        self.assertTrue(menu.exists())


if __name__ == "__main__":
    unittest.main()
