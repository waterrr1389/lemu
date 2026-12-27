"""Checks the signature of a package of Alpine: verify.py PACKAGE KEYS

A package is three gzip streams in one file: the signature of the second one,
the description with the hash of the third one, and the files.
"""

import hashlib
import io
import pathlib
import subprocess
import sys
import tarfile
import tempfile
import zlib

package, keys = map(pathlib.Path, sys.argv[1:])
streams, rest = [], package.read_bytes()
while rest:
    stream = zlib.decompressobj(wbits=31)
    text = stream.decompress(rest)
    streams.append((rest[: len(rest) - len(stream.unused_data)], text))
    rest = stream.unused_data
(_, signature), (control, description), (data, _) = streams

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
expected = dict(line.split(" = ", 1) for line in lines if " = " in line)["datahash"]
if hashlib.sha256(data).hexdigest() != expected:
    sys.exit(f"{package}: the files are not those that were signed")
