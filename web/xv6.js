// Reads the file system of xv6, to name what runs in its processes: the disk
// has the programs as they were linked, with their symbols.

const BLOCK = 1024;
const MAGIC = 0x10203040;
const ROOT = 1;
const FILE = 2;
const DIRECT = 12;

// The ELF files in the root directory of a disk: [{ name, bytes }]. None if
// this is not a disk of xv6. `read(offset, size)` gives null beyond the end.
export function programs(read) {
  const words = (block) => {
    const bytes = read(block * BLOCK, BLOCK);
    return bytes && new DataView(bytes.buffer, bytes.byteOffset, BLOCK);
  };
  const top = words(1);
  if (top?.getUint32(0, true) !== MAGIC) return [];
  const count = top.getUint32(12, true);
  const inodes = top.getUint32(24, true);

  // What a file contains, or null if it makes no sense.
  function contents(number, type) {
    if (number >= count) return null;
    const inode = read(inodes * BLOCK + 64 * number, 64);
    if (!inode) return null;
    const fields = new DataView(inode.buffer, inode.byteOffset, 64);
    const size = fields.getUint32(8, true);
    if (fields.getInt16(0, true) !== type || size > (DIRECT + BLOCK / 4) * BLOCK) return null;
    const bytes = new Uint8Array(size);
    const more = size > DIRECT * BLOCK ? words(fields.getUint32(12 + 4 * DIRECT, true)) : null;
    for (let index = 0; index * BLOCK < size; index++) {
      const block = index < DIRECT ? fields.getUint32(12 + 4 * index, true)
        : more?.getUint32(4 * (index - DIRECT), true);
      const part = block && read(block * BLOCK, BLOCK);
      if (!part) return null;
      bytes.set(part.subarray(0, size - index * BLOCK), index * BLOCK);
    }
    return bytes;
  }

  const found = [];
  const directory = contents(ROOT, 1) ?? new Uint8Array();
  for (let at = 0; at + 16 <= directory.length; at += 16) {
    const number = directory[at] | (directory[at + 1] << 8);
    const name = new TextDecoder().decode(directory.subarray(at + 2, at + 16)).replace(/\0.*$/s, "");
    const bytes = number ? contents(number, FILE) : null;
    if (bytes && new TextDecoder().decode(bytes.subarray(0, 4)) === "\x7fELF") found.push({ name, bytes });
  }
  return found;
}
