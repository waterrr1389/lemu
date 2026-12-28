"""Takes Alpine's package manager out of its package if the signature is right:
verify.py PACKAGE KEYS OLDEST OUTPUT

A package is three gzip streams in one file: the signature of the second one,
the description with the hash of the third one, and the files. The first one is
not signed, so nothing but the signature may be taken from it. Unpacking the
package as a whole would do that.

A signature tells who made a package, but not which one it is. So the name is
compared too, and packages from before OLDEST, in seconds since 1970, are
refused: a server could offer one whose faults are known.
"""

import hashlib
import io
import pathlib
import subprocess
import sys
import tarfile
import tempfile
import zlib

package, keys, output = (pathlib.Path(sys.argv[i]) for i in (1, 2, 4))
oldest = int(sys.argv[3])
streams, rest = [], package.read_bytes()
while rest:
    stream = zlib.decompressobj(wbits=31)
    text = stream.decompress(rest)
    streams.append((rest[: len(rest) - len(stream.unused_data)], text))
    rest = stream.unused_data
(_, signature), (control, description), (data, content) = streams

# The first two archives lack the end that tarfile expects, which it accepts.
with tarfile.open(fileobj=io.BytesIO(signature)) as files:
    entry = files.next()
    assert entry and entry.name.startswith(".SIGN.RSA."), "it is not signed"
    key = keys / pathlib.PurePath(entry.name.removeprefix(".SIGN.RSA.")).name
    signature = files.extractfile(entry).read()
with tempfile.NamedTemporaryFile() as file:
    file.write(signature)
    file.flush()
    command = ["openssl", "dgst", "-sha1", "-verify", key, "-signature", file.name]
    subprocess.run(command, input=control, check=True, stdout=subprocess.DEVNULL)
with tarfile.open(fileobj=io.BytesIO(description)) as files:
    lines = files.extractfile(".PKGINFO").read().decode().splitlines()
about = dict(line.split(" = ", 1) for line in lines if " = " in line)
if hashlib.sha256(data).hexdigest() != about["datahash"]:
    sys.exit(f"{package}: the files are not those that were signed")
if about["pkgname"] != "apk-tools-static":
    sys.exit(f"{package}: this is {about['pkgname']}")
if int(about["builddate"]) < oldest:
    sys.exit(f"{package}: version {about['pkgver']} is too old")
with tarfile.open(fileobj=io.BytesIO(content)) as files:
    output.write_bytes(files.extractfile("sbin/apk.static").read())
output.chmod(0o755)
