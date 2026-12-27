// Repack an Electron asar, swapping in newer copies of some of its files.
//
//   node patch.js <archive.asar> <pathInside>=<fileOnDisk> [...]
//
// The asar format is a small pickle header followed by the packed file data.
// Everything that is not listed on the command line is copied through byte for
// byte, so only the files that were actually edited change.
//
// This exists because the npm asar tool needs a whole tree of node modules and
// the cleanup pass removed most of them.

'use strict';

const fs = require('fs');
const path = require('path');
const crypto = require('crypto');

const BLOCK_SIZE = 4194304;

function sha256Blocks(bytes) {
  const blocks = [];
  for (let i = 0; i < bytes.length; i += BLOCK_SIZE) {
    blocks.push(crypto.createHash('sha256').update(bytes.subarray(i, i + BLOCK_SIZE)).digest('hex'));
  }
  if (blocks.length === 0) {
    blocks.push(crypto.createHash('sha256').update(bytes).digest('hex'));
  }
  return blocks;
}

function walk(node, prefix, out) {
  for (const name of Object.keys(node.files)) {
    const entry = node.files[name];
    const p = prefix ? prefix + '/' + name : name;
    if (entry.files) {
      walk(entry, p, out);
    } else {
      out.push([p, entry]);
    }
  }
}

function main() {
  const archive = process.argv[2];
  if (!archive) {
    console.error('usage: node patch.js <archive.asar> [insidePath=diskPath ...]');
    process.exit(2);
  }
  const replacements = {};
  for (const pair of process.argv.slice(3)) {
    const at = pair.indexOf('=');
    if (at < 0) continue;
    replacements[pair.slice(0, at)] = pair.slice(at + 1);
  }

  const buf = fs.readFileSync(archive);
  const jsonLen = buf.readUInt32LE(12);
  const header = JSON.parse(buf.toString('utf8', 16, 16 + jsonLen));
  const dataStart = 8 + buf.readUInt32LE(4);

  const entries = [];
  walk(header, '', entries);
  entries.sort((a, b) => Number(a[1].offset) - Number(b[1].offset));

  const chunks = [];
  let offset = 0;
  const changed = [];
  for (const [p, entry] of entries) {
    let bytes;
    if (replacements[p]) {
      bytes = fs.readFileSync(replacements[p]);
      changed.push(p);
    } else {
      const start = dataStart + Number(entry.offset);
      bytes = buf.subarray(start, start + entry.size);
    }
    const blocks = sha256Blocks(bytes);
    entry.size = bytes.length;
    entry.offset = String(offset);
    entry.integrity = {
      algorithm: 'SHA256',
      hash: crypto.createHash('sha256').update(bytes).digest('hex'),
      blockSize: BLOCK_SIZE,
      blocks: blocks,
    };
    chunks.push(bytes);
    offset += bytes.length;
  }

  const json = JSON.stringify(header);
  const jsonBytes = Buffer.from(json, 'utf8');
  const padded = jsonBytes.length + ((4 - (jsonBytes.length % 4)) % 4);

  const headerBuf = Buffer.alloc(8 + padded);
  headerBuf.writeUInt32LE(4 + padded, 0); // payload size of the header pickle
  headerBuf.writeUInt32LE(jsonBytes.length, 4); // length of the header string
  jsonBytes.copy(headerBuf, 8);

  const sizeBuf = Buffer.alloc(8);
  sizeBuf.writeUInt32LE(4, 0);
  sizeBuf.writeUInt32LE(headerBuf.length, 4);

  const outPath = archive + '.new';
  const out = fs.createWriteStream(outPath);
  out.write(sizeBuf);
  out.write(headerBuf);
  for (const chunk of chunks) {
    out.write(chunk);
  }
  out.end();
  out.on('close', () => {
    fs.renameSync(outPath, archive);
    console.log('repacked ' + archive + ' (' + entries.length + ' files, ' + changed.length + ' changed)');
    if (changed.length) console.log('changed: ' + changed.join(', '));
  });
}

main();
