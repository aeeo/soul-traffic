#!/usr/bin/env node
/**
 * 源码内容哈希：Sources 下全部文件加 Package.swift，按相对路径排序后逐个并入。
 * build-app.sh 在构建开始时算一次，成功后写进 build/source.sha256；accept.mjs 再算一次对照。
 * 用内容而不是修改时间：SwiftPM 发现内容没变就不重新链接，文件时间会让「没变的源码」误判成「产物过期」。
 */
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.dirname(path.dirname(fileURLToPath(import.meta.url)));

export function sourceHash(dir = root) {
  const rels = [];
  const walk = (d) => {
    for (const entry of fs.readdirSync(d, { withFileTypes: true })) {
      const abs = path.join(d, entry.name);
      if (entry.isDirectory()) walk(abs);
      else if (entry.isFile()) rels.push(path.relative(dir, abs));
    }
  };
  walk(path.join(dir, 'Sources'));
  rels.push('Package.swift');
  rels.sort();
  const h = crypto.createHash('sha256');
  for (const rel of rels) {
    h.update(rel);
    h.update('\0');
    h.update(fs.readFileSync(path.join(dir, rel)));
    h.update('\0');
  }
  return h.digest('hex');
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.stdout.write(`${sourceHash()}\n`);
}
