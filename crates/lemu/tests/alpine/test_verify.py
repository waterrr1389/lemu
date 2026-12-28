"""Offers packages to verify.py that a hostile or broken server could send.

Needs openssl, but no network: python3 -I test_verify.py
"""

import gzip
import hashlib
import io
import pathlib
import subprocess
import sys
import tarfile
import tempfile
import unittest

VERIFY = pathlib.Path(__file__).with_name("verify.py")
KEY = "somebody@example.org-1.rsa.pub"
SIGNED, FORGED = b"the signed program", b"a program nobody signed"
DATE = 1000


def archive(files, end=False):
    """A gzip stream; without the end mark, more of the archive can follow."""
    out = io.BytesIO()
    for name, content in files:
        entry = tarfile.TarInfo(name)
        entry.size = len(content)
        out.write(entry.tobuf() + content + bytes(-len(content) % 512))
    return gzip.compress(out.getvalue() + bytes(1024 if end else 0))


class Verify(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = pathlib.Path(folder.name)
        self.keys = self.folder / "keys"
        self.keys.mkdir()
        self.output = self.folder / "apk.static"
        self.private = self.key("private", self.keys / KEY)

    def key(self, name, public):
        private = self.folder / name
        for command in (
            ["genrsa", "-out", private, "2048"],
            ["rsa", "-in", private, "-pubout", "-out", public],
        ):
            subprocess.run(["openssl", *command], check=True, capture_output=True)
        return private

    def package(self, name="apk-tools-static", date=DATE, extra=(), private=None):
        """The three streams of a package, with `extra` files in the first."""
        data = archive([("sbin/apk.static", SIGNED)], end=True)
        about = {
            "pkgname": name,
            "pkgver": "1.0-r0",
            "builddate": date,
            "datahash": hashlib.sha256(data).hexdigest(),
        }
        lines = "".join(f"{key} = {value}\n" for key, value in about.items())
        control = archive([(".PKGINFO", lines.encode())])
        sign = ["openssl", "dgst", "-sha1", "-sign", private or self.private]
        signature = subprocess.run(sign, input=control, check=True, capture_output=True)
        first = [(f".SIGN.RSA.{KEY}", signature.stdout), *extra]
        return [archive(first, end=bool(extra)), control, data]

    def verify(self, package):
        path = self.folder / "package.apk"
        path.write_bytes(package)
        command = [sys.executable, "-I", VERIFY, path, self.keys, str(DATE), self.output]
        return subprocess.run(command, capture_output=True).returncode == 0

    def refuses(self, package):
        self.assertFalse(self.verify(package))
        self.assertFalse(self.output.exists(), "it left a program")

    def test_the_program_of_a_signed_package_is_taken(self):
        self.assertTrue(self.verify(b"".join(self.package())))
        self.assertEqual(self.output.read_bytes(), SIGNED)

    def test_a_program_beside_the_signature_is_not_taken(self):
        package = b"".join(self.package(extra=[("sbin/apk.static", FORGED)]))
        # Unpacked as a whole, the package gives the wrong one.
        with tarfile.open(fileobj=io.BytesIO(package)) as files:
            self.assertEqual(files.extractfile("sbin/apk.static").read(), FORGED)
        self.assertTrue(self.verify(package))
        self.assertEqual(self.output.read_bytes(), SIGNED)

    def test_other_files_or_more_of_them_are_refused(self):
        first, control, data = self.package()
        other = archive([("sbin/apk.static", FORGED)], end=True)
        self.refuses(first + control + other)
        self.refuses(first + control + data + other)
        self.refuses(first + control + other + data)
        self.refuses(first + other + control + data)

    def test_a_package_that_was_cut_off_is_refused(self):
        streams = self.package()
        package = b"".join(streams)
        ends = [len(streams[0]), len(streams[0] + streams[1])]
        for length in {0, 1, *ends, *(end + 20 for end in ends), len(package) - 1}:
            with self.subTest(length=length):
                self.refuses(package[:length])

    def test_another_signer_is_refused(self):
        stranger = self.key("stranger", self.folder / "stranger.pub")
        self.refuses(b"".join(self.package(private=stranger)))

    def test_another_package_and_an_old_one_are_refused(self):
        self.refuses(b"".join(self.package(name="busybox-static")))
        self.refuses(b"".join(self.package(date=DATE - 1)))


if __name__ == "__main__":
    unittest.main()
