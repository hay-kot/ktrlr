"""Distribution architecture guards, without downloads or release builds.

Run: uv run --no-project python -m unittest discover -s scripts -p test_distribution.py
"""

import hashlib
import json
import os
import re
import shutil
import tarfile
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parent.parent


class DistributionTests(unittest.TestCase):
    def setUp(self):
        self.work = tempfile.TemporaryDirectory(prefix="ktrlr-distribution-")
        self.addCleanup(self.work.cleanup)
        self.bin = Path(self.work.name)
        self.stub("uname", 'case "$1" in -s) echo "$TEST_OS";; -m) echo "$TEST_ARCH";; esac')
        self.stub("curl", 'echo "unexpected download" >&2; exit 97')
        self.stub("cargo", 'echo "unexpected build" >&2; exit 97')
        self.stub("sysctl", 'exit 1')

    def stub(self, name, body):
        path = self.bin / name
        path.write_text("#!/bin/sh\n" + body + "\n")
        path.chmod(0o755)

    def run_script(self, script, os_name, arch, *args):
        env = dict(os.environ, PATH=f"{self.bin}:{os.environ['PATH']}", TEST_OS=os_name, TEST_ARCH=arch)
        return subprocess.run(
            [str(ROOT / script), *args], cwd=ROOT, env=env,
            capture_output=True, text=True, check=False,
        )

    def test_intel_mac_installer_stops_before_download(self):
        for arch in ("x86_64", "amd64"):
            with self.subTest(arch=arch):
                result = self.run_script("distribution/install.sh", "Darwin", arch)
                self.assertEqual(result.returncode, 1)
                self.assertIn("Intel Macs aren't supported; build from source", result.stderr)
                self.assertNotIn("unexpected download", result.stderr)

    def test_unknown_os_installer_names_it(self):
        result = self.run_script("distribution/install.sh", "FreeBSD", "x86_64")
        self.assertEqual(result.returncode, 1)
        self.assertIn("no build for FreeBSD", result.stderr)
        self.assertNotIn("unexpected download", result.stderr)

    def test_rosetta_mac_installer_uses_arm64(self):
        for key in ("hw.optional.arm64", "sysctl.proc_translated"):
            with self.subTest(key=key):
                self.stub("sysctl", f'[ "$2" = "{key}" ] && echo 1')
                self.stub("curl", '''while [ "$#" -gt 0 ]; do
  if [ "$1" = -o ]; then
    printf '%s' '{"version":"test","targets":{"macos-aarch64":{"url":"test","sha256":"test"}}}' > "$2"
    exit 0
  fi
  shift
done
exit 97''')
                result = self.run_script("distribution/install.sh", "Darwin", "x86_64")
                self.assertEqual(result.returncode, 1)
                self.assertIn("Installing Ktrlr test for macos-aarch64", result.stdout)
                self.assertIn("download is damaged", result.stderr)
                self.assertNotIn("Intel Macs", result.stderr)

    def mac_installer(self, signature, status, verify_status=0):
        home = self.bin / "home"
        (home / ".local/bin").mkdir(parents=True)
        (home / ".local/bin/herdr-core").touch()
        source = self.bin / "source/Ktrlr.app/Contents"
        source.mkdir(parents=True)
        plist = b"signed release plist must stay unchanged"
        (source / "Info.plist").write_bytes(plist)
        archive = self.bin / "release.tar.gz"
        with tarfile.open(archive, "w:gz") as tar:
            tar.add(source.parent, arcname="Ktrlr.app")
        sha = hashlib.sha256(archive.read_bytes()).hexdigest()
        manifest = self.bin / "manifest.json"
        manifest.write_text('{"version":"1.0.0","targets":{"macos-aarch64":{"url":"release","sha256":"%s"}}}' % sha)
        self.stub("curl", f'''url=; out=; prev=
for a; do
  if [ "$prev" = -o ]; then out=$a; else case $a in -*) ;; *) url=$a ;; esac; fi
  prev=$a
done
case $url in */download/channels/stable.json) cp "{manifest}" "$out" ;; release) cp "{archive}" "$out" ;; *) exit 97 ;; esac''')
        installed = home / "Applications/Ktrlr.app/Contents/Info.plist"
        installed.parent.mkdir(parents=True)
        installed.write_bytes(b"previous installed app")
        fixture = self.bin / "signature.txt"
        fixture.write_text(signature)
        log = self.bin / "codesign.log"
        self.stub("codesign", f'''echo "$*" >> "{log}"
case "$1" in
  -dvv) cat "{fixture}" >&2; exit {status} ;;
  --verify) exit {verify_status} ;;
  --force) exit 0 ;;
  *) exit 97 ;;
esac''')
        plist_log = self.bin / "plist.log"
        self.stub("PlistBuddy", f'''echo "$*" >> "{plist_log}"
printf 'dev PATH added' >> "$3"''')
        # Remap only the system tools in a scratch copy; production uses absolute paths.
        script = (ROOT / "distribution/install.sh").read_text()
        self.assertNotIn("\n    codesign ", script)
        script = script.replace("/usr/bin/codesign", str(self.bin / "codesign"))
        script = script.replace("/usr/libexec/PlistBuddy", str(self.bin / "PlistBuddy"))
        installer = self.bin / "install.sh"
        installer.write_text(script)
        env = dict(os.environ, PATH=f"{self.bin}:{os.environ['PATH']}", TEST_OS="Darwin",
                   TEST_ARCH="arm64", HOME=str(home), KTRLR_INSTALL_DIR=str(home / "Applications"))
        result = subprocess.run(["sh", str(installer)], cwd=ROOT, env=env,
                                capture_output=True, text=True, check=False)
        return result, installed.read_bytes(), log.read_text().splitlines(), plist_log.exists(), plist

    def linux_installer(self, prepare, args=(), channels=("stable",), flaky=0):
        """Runs install.sh as Linux in a scratch HOME after `prepare(data)` set up ~/.local/share. Only the `channels`
        manifests exist, and the first `flaky` manifest fetches fail."""
        home = self.bin / "home"
        data = home / ".local/share"
        data.mkdir(parents=True)
        prepare(data)
        source = self.bin / "source/ktrlr"
        source.mkdir(parents=True)
        (source / "ktrlr").write_text("#!/bin/sh\necho ktrlr 1.0.0\n")
        (source / "ktrlr").chmod(0o755)
        (source / "ktrl").write_text("#!/bin/sh\n")
        (source / "ktrl").chmod(0o755)
        (source / "ktrlr.svg").write_text("<svg/>")
        archive = self.bin / "release.tar.gz"
        with tarfile.open(archive, "w:gz") as tar:
            tar.add(source, arcname="ktrlr")
        sha = hashlib.sha256(archive.read_bytes()).hexdigest()
        manifest = self.bin / "manifest.json"
        # As release-platforms.yml writes it: "ktrl" after "targets", with the same platform names.
        manifest.write_text('{"version":"1.0.0","targets":{"linux-aarch64":{"url":"other","sha256":"x"},'
                            '"linux-x86_64":{"url":"release","sha256":"%s"}},'
                            '"ktrl":{"linux-x86_64":{"url":"ktrl-linux-x86_64","sha256":"y"}}}' % sha)
        self.stub("curl", f'''url=; out=; prev=
for a; do
  if [ "$prev" = -o ]; then out=$a; else case $a in -*) ;; *) url=$a ;; esac; fi
  prev=$a
done
echo "$url" >> "{self.bin}/curl.log"
case $url in
  */download/channels/*.json)
    fails=$(cat "{self.bin}/flaky" 2>/dev/null || echo 0)
    if [ "$fails" -gt 0 ]; then echo $((fails - 1)) > "{self.bin}/flaky"; exit 22; fi
    channel=${{url##*/}}
    case " {' '.join(channels)} " in *" ${{channel%.json}} "*) cp "{manifest}" "$out" ;; *) exit 22 ;; esac ;;
  release) cp "{archive}" "$out" ;;
  *) exit 97 ;;
esac''')
        (self.bin / "flaky").write_text(str(flaky))
        env = dict(os.environ, PATH=f"{self.bin}:{os.environ['PATH']}", TEST_OS="Linux", TEST_ARCH="x86_64", HOME=str(home))
        env.pop("XDG_DATA_HOME", None)
        env.pop("XDG_CONFIG_HOME", None)
        result = subprocess.run(["sh", str(ROOT / "distribution/install.sh"), *args], cwd=ROOT, env=env,
                                capture_output=True, text=True, check=False)
        return result, home, data

    def test_linux_installer_puts_the_app_in_its_own_folder_and_keeps_data_and_core(self):
        def prepare(data):
            ktrlr = data / "ktrlr"
            (ktrlr / "core/0.1.23").mkdir(parents=True)
            (ktrlr / "core/0.1.23/herdr-core").write_text("core")
            (ktrlr / "bin").mkdir()
            (ktrlr / "sessions.db").write_text("sessions")
            (ktrlr / "machine_id").write_text("id")
            (ktrlr / "app").mkdir()
            (ktrlr / "app/ktrlr").write_text("previous app")
        result, home, data = self.linux_installer(prepare)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        ktrlr = data / "ktrlr"
        self.assertEqual((ktrlr / "app/ktrlr").read_text(), "#!/bin/sh\necho ktrlr 1.0.0\n")
        self.assertEqual((ktrlr / "sessions.db").read_text(), "sessions")
        self.assertEqual((ktrlr / "machine_id").read_text(), "id")
        self.assertEqual((ktrlr / "core/0.1.23/herdr-core").read_text(), "core")
        self.assertTrue((ktrlr / "bin").is_dir())
        self.assertFalse((ktrlr / "app.new").exists())
        self.assertEqual(os.readlink(home / ".local/bin/ktrlr"), str(ktrlr / "app/ktrlr"))
        self.assertEqual(os.readlink(home / ".local/bin/ktrl"), str(ktrlr / "app/ktrl"))
        desktop = (data / "applications/ktrlr.desktop").read_text()
        self.assertIn(f"Exec={home}/.local/bin/ktrlr %u", desktop)
        self.assertIn("MimeType=x-scheme-handler/ktrlr;", desktop, "ktrlr:// links open the app")

    def curl_log(self):
        return (self.bin / "curl.log").read_text().splitlines()

    def test_linux_installer_reads_stable_by_default_and_writes_no_channel(self):
        result, home, data = self.linux_installer(lambda data: None)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue(self.curl_log()[0].endswith("/download/channels/stable.json"))
        self.assertFalse((home / ".config/ktrlr").exists(), "the app settles its own channel")

    def test_linux_installer_takes_dev_while_nothing_is_stable(self):
        result, home, data = self.linux_installer(lambda data: None, channels=("dev",))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("No Stable release", result.stdout)
        self.assertEqual([u.rsplit("/", 1)[1] for u in self.curl_log()[:3]], ["stable.json", "stable.json", "dev.json"])
        self.assertFalse((home / ".config/ktrlr").exists())

    def test_linux_installer_never_swaps_a_picked_channel(self):
        result, home, data = self.linux_installer(lambda data: None, args=("--channel", "stable"), channels=("dev",))
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("cannot read the stable channel", result.stderr)
        self.assertNotIn("dev.json", " ".join(self.curl_log()))

    def test_linux_installer_retries_the_manifest_once(self):
        result, home, data = self.linux_installer(lambda data: None, flaky=1)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual([u.rsplit("/", 1)[1] for u in self.curl_log()[:2]], ["stable.json", "stable.json"])

    def test_linux_installer_writes_a_picked_channel_only_into_new_files(self):
        def prepare(data):
            config = data.parent.parent / ".config/ktrlr"
            config.mkdir(parents=True)
            (config / "settings.json").write_text('{"theme": "mine"}')
        result, home, data = self.linux_installer(prepare, args=("--channel=dev",), channels=("dev",))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        config = home / ".config/ktrlr"
        self.assertEqual((config / "settings.json").read_text(), '{"theme": "mine"}', "an existing file keeps its channel")
        self.assertIn("settings.json exists", result.stdout)
        self.assertEqual(json.loads((config / "daemon.json").read_text()), {"updates": {"channel": "dev"}})

    def test_linux_installer_refuses_an_unknown_channel_or_argument(self):
        for args, message in [(("--channel", "beta"), "no channel beta"), (("--channel",), "--channel needs"), (("--yes",), "unknown argument --yes")]:
            with self.subTest(args=args):
                self.setUp()
                result, home, data = self.linux_installer(lambda data: None, args=args)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn(message, result.stderr)
                self.assertFalse((self.bin / "curl.log").exists(), "it stops before any download")

    def test_linux_installer_refuses_an_app_folder_that_holds_daemon_data_or_a_core(self):
        for kept in ["machine_id", "sessions.db", "core", "bin"]:
            with self.subTest(kept=kept):
                self.setUp()

                def prepare(data, kept=kept):
                    app = data / "ktrlr/app"
                    app.mkdir(parents=True)
                    if kept in ("core", "bin"):
                        (app / kept).mkdir()
                    else:
                        (app / kept).write_text("data")
                result, home, data = self.linux_installer(prepare)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn(f"holds {kept}, so it is not only the app", result.stderr)
                self.assertTrue((data / "ktrlr/app" / kept).exists(), "the folder stays as it was")
                self.assertFalse((home / ".local/bin/ktrlr").exists())

    def test_mac_installer_preserves_certificate_signed_bundle(self):
        fixture = (ROOT / "scripts/fixtures/codesign/developer-id.txt").read_text()
        result, installed, calls, edited, plist = self.mac_installer(fixture, 0)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(installed, plist)
        self.assertFalse(edited)
        self.assertEqual(len(calls), 2)
        self.assertTrue(calls[0].startswith("-dvv "))
        self.assertTrue(calls[1].startswith("--verify --deep --strict "))

    def test_mac_installer_prepares_adhoc_bundle(self):
        self.check_dev_installer("adhoc", 0)

    def test_mac_installer_prepares_unsigned_bundle(self):
        self.check_dev_installer("unsigned", 1)

    def check_dev_installer(self, fixture_name, status):
        fixture = (ROOT / f"scripts/fixtures/codesign/{fixture_name}.txt").read_text()
        result, installed, calls, edited, plist = self.mac_installer(fixture, status)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(installed, plist + b"dev PATH added")
        self.assertTrue(edited)
        self.assertEqual(len(calls), 2)
        self.assertTrue(calls[1].startswith("--force --sign - "))

    def test_mac_installer_unknown_signature_leaves_installed_app_untouched(self):
        result, installed, calls, edited, _ = self.mac_installer("codesign: internal error", 1)
        self.assertEqual(result.returncode, 1)
        self.assertIn("cannot determine app signature: codesign: internal error", result.stderr)
        self.assertEqual(installed, b"previous installed app")
        self.assertFalse(edited)
        self.assertEqual(len(calls), 1)
        self.assertTrue(calls[0].startswith("-dvv "))

    def test_mac_installer_invalid_release_leaves_installed_app_untouched(self):
        fixture = (ROOT / "scripts/fixtures/codesign/developer-id.txt").read_text()
        result, installed, calls, edited, _ = self.mac_installer(fixture, 0, verify_status=1)
        self.assertEqual(result.returncode, 1)
        self.assertIn("invalid app signature", result.stderr)
        self.assertEqual(installed, b"previous installed app")
        self.assertFalse(edited)
        self.assertEqual(len(calls), 2)
        self.assertTrue(calls[1].startswith("--verify --deep --strict "))

    def test_intel_mac_package_stops_before_build(self):
        for args in ((), ("x86_64-apple-darwin",)):
            with self.subTest(args=args):
                result = self.run_script("scripts/package", "Darwin", "x86_64", *args)
                self.assertEqual(result.returncode, 1)
                self.assertIn("Intel Macs aren't supported; build from source", result.stderr)
                self.assertNotIn("unexpected build", result.stderr)

    def test_supported_installers_still_try_download(self):
        for os_name, arch in (("Darwin", "arm64"), ("Linux", "x86_64"), ("Linux", "aarch64")):
            with self.subTest(os=os_name, arch=arch):
                result = self.run_script("distribution/install.sh", os_name, arch)
                self.assertEqual(result.returncode, 1)
                self.assertIn("unexpected download", result.stderr)
                self.assertNotIn("Intel Macs", result.stderr)

    def test_windows_installer_downloads_from_the_github_release_like_install_sh(self):
        ps1 = (ROOT / "distribution/install.ps1").read_text()
        sh = (ROOT / "distribution/install.sh").read_text()
        self.assertNotIn("herdr.dev", ps1, "nothing talks to herdr's servers; the app fetches its own core")
        self.assertNotIn("HERDR_RELEASES_URL", ps1)
        ps1_default = re.search(r'\$env:KTRLR_RELEASES_URL\.TrimEnd\("/"\) \} else \{ "([^"]+)" \}', ps1)
        sh_default = re.search(r"releases=\$\{KTRLR_RELEASES_URL:-([^}]+)\}", sh)
        self.assertIsNotNone(ps1_default)
        self.assertEqual(ps1_default.group(1), sh_default.group(1))
        self.assertIn('"$releases/download/channels/$name.json"', ps1, "install.ps1 reads a channel's manifest, as install.sh does")
        self.assertIn('"$releases/download/channels/$1.json"', sh, "install.sh reads a channel's manifest (release channels, section 6)")
        release = (ROOT / "scripts/release").read_text()
        repo = re.search(r"repo=\$\{KTRLR_RELEASE_REPO:-([^}]+)\}", release).group(1)
        self.assertEqual(ps1_default.group(1), f"https://github.com/{repo}/releases", "the release the gate publishes")
        self.assertIn(f"irm {ps1_default.group(1)}/latest/download/install.ps1 | iex", ps1)
        self.assertIn('$target = "windows-x86_64"', ps1, "the target scripts/package names ktrlr-windows-x86_64.tar.gz")
        self.assertIn('cp distribution/install.ps1 "$out/install.ps1"', release)
        self.assertRegex(release, r"assets=\([^)]*\binstall\.ps1\b")
        self.assertRegex((ROOT / "scripts/release-assets").read_text(), r"want=\([^)]*\binstall\.ps1\b")

    def test_packages_keep_full_notices_on_every_platform(self):
        checkout = self.bin / "checkout"
        for path in [
            "Cargo.toml", "LICENSE", "THIRD-PARTY-NOTICES", "scripts/package", "scripts/cargo",
            "assets/icons/ktrlr.svg", "assets/icons/Ktrlr.icns",
        ]:
            destination = checkout / path
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / path, destination)
        shutil.copytree(ROOT / "assets/icons/hicolor", checkout / "assets/icons/hicolor")
        sign = checkout / "scripts/mac-sign"
        sign.write_text("#!/bin/sh\nexit 0\n")
        sign.chmod(0o755)
        release = checkout / "target/release"
        release.mkdir(parents=True)
        for name in ("ktrlr", "ktrlr.exe", "ktrl", "ktrl.exe"):
            (release / name).write_bytes(b"test binary")
        self.stub("cargo", "exit 0")
        for os_name, arch, target, prefix, ktrl in (
            ("Linux", "x86_64", "linux-x86_64", "ktrlr", "ktrlr/ktrl"),
            ("Darwin", "arm64", "macos-aarch64", "Ktrlr.app/Contents/Resources", "Ktrlr.app/Contents/MacOS/ktrl"),
            ("MINGW64_NT", "x86_64", "windows-x86_64", "ktrlr", "ktrlr/ktrl.exe"),
        ):
            with self.subTest(target=target):
                result = self.run_script(checkout / "scripts/package", os_name, arch)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                with tarfile.open(checkout / f"dist/ktrlr-{target}.tar.gz") as archive:
                    self.assertEqual(archive.extractfile(ktrl).read(), b"test binary", "the app ships its ktrl")
                    for name in ("LICENSE", "THIRD-PARTY-NOTICES"):
                        self.assertEqual(
                            archive.extractfile(f"{prefix}/{name}").read(),
                            (ROOT / name).read_bytes(),
                        )
                    if target.startswith("windows"):
                        self.assertEqual(archive.extractfile("ktrlr/ktrlr.exe").read(), b"test binary",
                                         "install.ps1 takes the app from ktrlr\\ktrlr.exe")
                    if target.startswith("linux"):
                        self.assertEqual(
                            archive.extractfile("ktrlr/icons/16x16/apps/ktrlr.png").read(),
                            (ROOT / "assets/icons/hicolor/16x16/apps/ktrlr.png").read_bytes(),
                        )
        self.stub("cargo", 'echo "unexpected build" >&2; exit 97')
        for name in ("LICENSE", "THIRD-PARTY-NOTICES"):
            notice = checkout / name
            original = notice.read_bytes()
            for state in ("empty", "missing"):
                with self.subTest(notice=name, state=state):
                    if state == "empty":
                        notice.write_bytes(b"")
                    else:
                        notice.unlink()
                    result = self.run_script(checkout / "scripts/package", "Linux", "x86_64")
                    self.assertEqual(result.returncode, 1)
                    self.assertIn(f"{name} is missing or empty", result.stderr)
                    self.assertNotIn("unexpected build", result.stderr)
            notice.write_bytes(original)

    def test_supported_packages_still_try_build(self):
        for os_name, arch in (("Darwin", "arm64"), ("Linux", "x86_64"), ("Linux", "aarch64")):
            with self.subTest(os=os_name, arch=arch):
                result = self.run_script("scripts/package", os_name, arch)
                self.assertEqual(result.returncode, 97)
                self.assertIn("unexpected build", result.stderr)
                self.assertNotIn("Intel Macs", result.stderr)

    def publish(self, tag="v1.2.3", exists=False, draft=False, edit_rc=0, edit_ignored=False):
        """Runs scripts/release-publish against a gh stub that keeps the release's state in files."""
        state = self.bin / "gh-state"
        state.mkdir()
        if exists:
            (state / "exists").touch()
        (state / "draft").write_text("true" if draft else "false")
        if edit_ignored:
            (state / "edit_ignored").touch()
        self.stub("gh", f'''st="{state}"
echo "$*" >> "$st/calls"
case "$1 $2" in
  "release view") [ -f "$st/exists" ] || exit 1; case "$*" in *isDraft*) cat "$st/draft" ;; esac ;;
  "release create") touch "$st/exists" ;;
  "release upload") ;;
  "release edit") [ -f "$st/edit_ignored" ] || echo false > "$st/draft"; exit {edit_rc} ;;
  *) exit 99 ;;
esac''')
        notes = self.bin / "changelog.md"
        notes.write_text("notes")
        result = self.run_script("scripts/release-publish", "Darwin", "arm64", tag, "o/r", str(notes), str(notes))
        calls = (state / "calls").read_text().splitlines()
        return result, calls, (state / "draft").read_text().strip()

    def test_release_publish_finishes_a_draft_an_earlier_attempt_left(self):
        result, calls, draft = self.publish(exists=True, draft=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(any(c.startswith("release upload v1.2.3 -R o/r --clobber") for c in calls), calls)
        self.assertIn("release edit v1.2.3 -R o/r --draft=false --latest", calls)
        self.assertEqual(draft, "false")

    def test_release_publish_trusts_the_release_state_over_an_edit_that_answered_500(self):
        result, _, draft = self.publish(exists=True, draft=True, edit_rc=1)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(draft, "false")

    def test_release_publish_fails_while_the_release_stays_a_draft(self):
        result, _, _ = self.publish(exists=True, draft=True, edit_rc=1, edit_ignored=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("v1.2.3 is still a draft", result.stderr)

    def test_release_publish_creates_a_new_release_and_leaves_a_published_one_alone(self):
        result, calls, _ = self.publish()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(any(c.startswith("release create v1.2.3 -R o/r --verify-tag") for c in calls), calls)
        self.assertFalse(any(c.startswith("release edit") for c in calls), calls)

    def test_release_publish_does_not_mark_a_prerelease_latest(self):
        result, calls, draft = self.publish(tag="v1.2.3-rc.1", exists=True, draft=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("release edit v1.2.3-rc.1 -R o/r --draft=false", calls)
        self.assertEqual(draft, "false")

    def test_release_counts_a_draft_as_not_released(self):
        release = (ROOT / "scripts/release").read_text()
        complete = re.search(r"release_complete\(\) \{(.*?)\n\}", release, re.S).group(1)
        self.assertIn("select(.isDraft | not)", complete)
        self.assertIn("scripts/release-publish", release)


if __name__ == "__main__":
    unittest.main()
