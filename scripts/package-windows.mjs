#!/usr/bin/env node
/**
 * 构建并打包 Windows x64 便携版：
 *   - cargo build --release --locked --manifest-path windows/Cargo.toml
 *   - 组装 build/windows-x64/（三个 exe + README.txt + LICENSE + NOTICE.txt）
 *   - 生成 dist/SoulTraffic-<版本>-windows-x64.zip 与 dist/SHA256SUMS-windows-x64
 *
 * 版本号唯一事实源是 Sources/SoulTrafficCore/Version.swift；同时校验 tauri.conf.json 与
 * windows/Cargo.toml 的版本一致。EXPECTED_VERSION 环境变量用于 release tag 校验。
 * 未签名、仅 x64；不生成 MSI/安装器。
 */
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const root = path.dirname(path.dirname(fileURLToPath(import.meta.url)));

function fail(message) {
  console.error(`error: ${message}`);
  process.exit(1);
}

function readVersion() {
  const file = path.join(root, 'Sources/SoulTrafficCore/Version.swift');
  const source = fs.readFileSync(file, 'utf8');
  const match = source.match(/static let version = "([^"]+)"/);
  if (!match) fail('未能从 Sources/SoulTrafficCore/Version.swift 读出版本号');
  return match[1];
}

function readCargoVersion() {
  const text = fs.readFileSync(path.join(root, 'windows/Cargo.toml'), 'utf8');
  const section = text.match(/\[workspace\.package\][\s\S]*?(?=\n\[|$)/);
  const match = section && section[0].match(/^version\s*=\s*"([^"]+)"/m);
  if (!match) fail('未能从 windows/Cargo.toml 的 [workspace.package] 读出版本号');
  return match[1];
}

function readTauriVersion() {
  const text = fs.readFileSync(path.join(root, 'windows/app/tauri.conf.json'), 'utf8');
  const match = text.match(/"version"\s*:\s*"([^"]+)"/);
  if (!match) fail('未能从 windows/app/tauri.conf.json 读出版本号');
  return match[1];
}

function run(command, args, options = {}) {
  const result = spawnSync(command, args, { cwd: root, stdio: 'inherit', ...options });
  if (result.error) fail(`${command} 无法启动：${result.error.message}`);
  if (result.status !== 0) fail(`${command} ${args.join(' ')} 退出码 ${result.status}`);
}

// ---------- 最小 ZIP 写入（deflate + CRC32，UTF-8 文件名，固定时间戳便于复现）----------

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n += 1) {
    let c = n;
    for (let k = 0; k < 8; k += 1) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c >>> 0;
  }
  return table;
})();

function crc32(buffer) {
  let crc = 0xffffffff;
  for (const byte of buffer) crc = CRC_TABLE[(crc ^ byte) & 0xff] ^ (crc >>> 8);
  return (crc ^ 0xffffffff) >>> 0;
}

// 固定 2026-01-01 00:00:00（DOS 日期/时间）。
const DOS_TIME = 0;
const DOS_DATE = ((2026 - 1980) << 9) | (1 << 5) | 1;

function makeZip(entries) {
  const localParts = [];
  const centralParts = [];
  let offset = 0;
  for (const entry of entries) {
    const name = Buffer.from(entry.name, 'utf8');
    const data = entry.data;
    const compressed = zlib.deflateRawSync(data, { level: 9 });
    const crc = crc32(data);

    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0x0800, 6);
    local.writeUInt16LE(8, 8);
    local.writeUInt16LE(DOS_TIME, 10);
    local.writeUInt16LE(DOS_DATE, 12);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(compressed.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(name.length, 26);
    local.writeUInt16LE(0, 28);
    localParts.push(local, name, compressed);

    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(0x0800, 8);
    central.writeUInt16LE(8, 10);
    central.writeUInt16LE(DOS_TIME, 12);
    central.writeUInt16LE(DOS_DATE, 14);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(compressed.length, 20);
    central.writeUInt32LE(data.length, 24);
    central.writeUInt16LE(name.length, 28);
    central.writeUInt16LE(0, 30);
    central.writeUInt16LE(0, 32);
    central.writeUInt16LE(0, 34);
    central.writeUInt16LE(0, 36);
    central.writeUInt32LE(0, 38);
    central.writeUInt32LE(offset, 42);
    centralParts.push(central, name);

    offset += 30 + name.length + compressed.length;
  }
  const centralSize = centralParts.reduce((sum, part) => sum + part.length, 0);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(entries.length, 8);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(centralSize, 12);
  eocd.writeUInt32LE(offset, 16);
  eocd.writeUInt16LE(0, 20);
  return Buffer.concat([...localParts, ...centralParts, eocd]);
}

// ---------- 主流程 ----------

const version = readVersion();
const cargoVersion = readCargoVersion();
const tauriVersion = readTauriVersion();
if (cargoVersion !== version) fail(`windows/Cargo.toml 版本 ${cargoVersion} 与 Version.swift ${version} 不一致`);
if (tauriVersion !== version) fail(`tauri.conf.json 版本 ${tauriVersion} 与 Version.swift ${version} 不一致`);
if (process.env.EXPECTED_VERSION && process.env.EXPECTED_VERSION !== version) {
  fail(`期望版本 ${process.env.EXPECTED_VERSION} 与 Version.swift ${version} 不一致`);
}

console.log(`[package-windows] 版本 ${version}，构建 release（--locked）…`);
const cargo = process.env.CARGO || 'cargo';
// 与仓库根 .cargo/config.toml 一致：静态 CRT，避免分发的 exe 依赖 VCRUNTIME140.dll。
const cargoEnv = { ...process.env };
if (process.platform === 'win32') {
  const flag = '-C target-feature=+crt-static';
  cargoEnv.RUSTFLAGS = cargoEnv.RUSTFLAGS ? `${cargoEnv.RUSTFLAGS} ${flag}` : flag;
}
run(cargo, [
  'build',
  '--release',
  '--locked',
  '--manifest-path',
  path.join('windows', 'Cargo.toml'),
], { env: cargoEnv });

const releaseDir = path.join(root, 'windows', 'target', 'release');
const binaries = [
  ['SoulTraffic.exe', 'SoulTraffic.exe'],
  ['soul-traffic-cli.exe', 'soul-traffic-cli.exe'],
  ['soul-traffic-service.exe', 'soul-traffic-service.exe'],
];
for (const [source] of binaries) {
  const file = path.join(releaseDir, source);
  if (!fs.existsSync(file) || fs.statSync(file).size === 0) fail(`缺少构建产物：${path.relative(root, file)}`);
}

const stage = path.join(root, 'build', 'windows-x64');
fs.rmSync(stage, { recursive: true, force: true });
fs.mkdirSync(stage, { recursive: true });

const staged = [];
for (const [source, name] of binaries) {
  fs.copyFileSync(path.join(releaseDir, source), path.join(stage, name));
  staged.push(name);
}
const extras = [
  [path.join('windows', 'README-windows.txt'), 'README.txt'],
  ['LICENSE', 'LICENSE'],
  [path.join('windows', 'NOTICE.txt'), 'NOTICE.txt'],
];
for (const [source, name] of extras) {
  const sourcePath = path.join(root, source);
  if (!fs.existsSync(sourcePath)) fail(`缺少打包文件：${source}`);
  fs.copyFileSync(sourcePath, path.join(stage, name));
  staged.push(name);
}

const entries = staged
  .slice()
  .sort()
  .map((name) => ({ name, data: fs.readFileSync(path.join(stage, name)) }));
const zip = makeZip(entries);

const dist = path.join(root, 'dist');
fs.mkdirSync(dist, { recursive: true });
const zipName = `SoulTraffic-${version}-windows-x64.zip`;
const zipPath = path.join(dist, zipName);
fs.writeFileSync(zipPath, zip);
const hash = crypto.createHash('sha256').update(zip).digest('hex');
const checksumName = 'SHA256SUMS-windows-x64';
fs.writeFileSync(path.join(dist, checksumName), `${hash}  ${zipName}\n`);

console.log(`[package-windows] 暂存目录：${path.relative(root, stage)}`);
console.log(`[package-windows] 产物：${path.relative(root, zipPath)}（${(zip.length / 1024 / 1024).toFixed(2)} MiB）`);
console.log(`[package-windows] 校验：${path.relative(root, path.join(dist, checksumName))}`);
console.log(`${hash}  ${zipName}`);
console.log('note: 未签名、仅 x64；Windows 10 1903+ / Windows 11。');
