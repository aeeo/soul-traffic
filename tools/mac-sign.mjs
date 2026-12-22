#!/usr/bin/env node
/**
 * 本地 macOS 代码签名入口。
 *
 * 为什么要有它：TCC（辅助功能 / 屏幕录制 / 完全磁盘访问）记的不是「这个 App」，
 * 而是授权那一刻的 designated requirement（DR）。ad-hoc 签名的 DR 只有
 * `cdhash H"…"`，换一个二进制就换一个身份，授权跟着漂；固定证书的 DR 是
 * `identifier "…" and certificate root = H"…"`，跨重建不变。
 *
 * 所以规则只有一条：**每个 .app 都用同一个身份签**。身份是机器属性，不是项目属性，
 * 不随应用分发。
 *
 *   node tools/mac-sign.mjs build/SoulTomato.app
 *   node tools/mac-sign.mjs build/SoulTomato.app --json
 *   node tools/mac-sign.mjs app --nested            # Contents/MacOS 下有多个可执行文件
 *   node tools/mac-sign.mjs app --identity "Developer ID Application: …" --runtime --timestamp
 *
 * 找不到身份时退回 ad-hoc 并告警（新 clone 的机器要能先构建起来），
 * 加 --require-identity 则直接失败。
 *
 * 退出码：0 成功（含显式退回 ad-hoc）；1 签名或校验失败；2 用法错误。
 */
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';

export const DEFAULT_IDENTITY = 'Soul Local Signing';
export const SIGNING_HOME = path.join(os.homedir(), '.config', 'soul-signing');
export const DEFAULT_KEYCHAIN = path.join(SIGNING_HOME, 'signing.keychain-db');

const USAGE = `用法：
  node tools/mac-sign.mjs <App.app> [选项]

选项：
  --identity <名字>     签名身份，默认 $SOUL_SIGN_IDENTITY 或 "${DEFAULT_IDENTITY}"
  --keychain <路径>     钥匙串，默认 $SOUL_SIGN_KEYCHAIN 或 ~/.config/soul-signing/signing.keychain-db
  --search-keychains    不指定钥匙串，走系统搜索列表（分发用的 Developer ID 在那里）
  --nested              先签 Contents/MacOS 下的每个可执行文件，再签整个包
  --runtime             加 --options runtime（分发构建用）
  --timestamp           加 --timestamp（分发构建用，需要网络）
  --require-identity    找不到身份就失败，不退回 ad-hoc
  --print-dr            只打印当前指定要求，不签名
  --json                机器可读输出
  --help, -h            显示本帮助

`;

export class SignError extends Error {}
export class UsageError extends Error {}

/** 跑一条命令；不抛异常，把 status / stdout / stderr 一起交给调用方判断。 */
export function runCommand(command, args) {
  const result = spawnSync(command, args, { encoding: 'utf8' });
  return {
    ok: !result.error && result.status === 0,
    status: result.status,
    stdout: result.stdout || '',
    stderr: result.stderr || '',
    error: result.error || null,
  };
}

/** 口令文件跟着钥匙串走：同一个目录下的 password。 */
export function passwordFileFor(keychain = DEFAULT_KEYCHAIN) {
  return path.join(path.dirname(keychain), 'password');
}

/** 口令来源：环境变量优先，其次钥匙串旁边的 password 文件（600）。 */
export function keychainPassword(keychain = DEFAULT_KEYCHAIN) {
  if (process.env.SOUL_SIGN_KEYCHAIN_PASSWORD) return process.env.SOUL_SIGN_KEYCHAIN_PASSWORD;
  try {
    const value = fs.readFileSync(passwordFileFor(keychain), 'utf8').trim();
    return value || null;
  } catch {
    return null;
  }
}

/** 列出钥匙串里可用于代码签名的身份（含未被系统信任的自签身份）。 */
export function listIdentities(keychain = DEFAULT_KEYCHAIN) {
  if (keychain && !fs.existsSync(keychain)) return [];
  const args = ['find-identity', '-p', 'codesigning'];
  if (keychain) args.push(keychain);
  const result = runCommand('security', args);
  if (!result.ok) return [];
  const names = [];
  for (const line of result.stdout.split('\n')) {
    const match = line.match(/^\s*\d+\)\s+[0-9A-Fa-f]{40}\s+"(.+?)"/);
    if (match) names.push(match[1]);
  }
  return names;
}

/**
 * 身份是否在钥匙串里；不判断证书是否被系统信任（自签身份本来就不被信任）。
 * searchKeychains 为真时不指定钥匙串，走系统搜索列表（分发用的 Developer ID 在那里）。
 */
export function resolveIdentity(options = {}) {
  const keychain = options.searchKeychains
    ? null
    : options.keychain || process.env.SOUL_SIGN_KEYCHAIN || DEFAULT_KEYCHAIN;
  const name = options.identity || process.env.SOUL_SIGN_IDENTITY || DEFAULT_IDENTITY;
  const available = listIdentities(keychain);
  return { name, keychain, available, found: available.includes(name) };
}

export function unlockKeychain(keychain = DEFAULT_KEYCHAIN, password = keychainPassword(keychain)) {
  if (!password || !fs.existsSync(keychain)) return false;
  return runCommand('security', ['unlock-keychain', '-p', password, keychain]).ok;
}

export function readInfoPlist(appPath) {
  const plist = path.join(appPath, 'Contents', 'Info.plist');
  if (!fs.existsSync(plist)) return null;
  const result = runCommand('plutil', ['-convert', 'json', '-o', '-', plist]);
  if (!result.ok) return null;
  try {
    return JSON.parse(result.stdout);
  } catch {
    return null;
  }
}

/** codesign -d -r- 把指定要求写在 stderr；合成出来的要求前面带 #。 */
export function readDesignatedRequirement(appPath) {
  const result = runCommand('codesign', ['-d', '-r-', appPath]);
  const text = `${result.stdout}\n${result.stderr}`;
  const line = text.split('\n').find((item) => item.includes('designated =>'));
  if (!line) return null;
  return line.replace(/^\s*#?\s*designated\s*=>\s*/, '').trim() || null;
}

/** ad-hoc 的 DR 只有 cdhash（多架构时是 cdhash or cdhash）。 */
export function isAdhocRequirement(requirement) {
  return Boolean(requirement) && /^cdhash\s+H"/.test(requirement);
}

export function readCDHash(appPath) {
  const result = runCommand('codesign', ['-d', '--verbose=4', appPath]);
  const match = `${result.stdout}\n${result.stderr}`.match(/^CDHash=(\S+)/m);
  return match ? match[1] : null;
}

/** 只读：不签名，只报告当前 App 的 DR / cdhash / bundle id。 */
export function inspectApp(appPath) {
  const app = path.resolve(appPath);
  const info = readInfoPlist(app) || {};
  const requirement = readDesignatedRequirement(app);
  return {
    app,
    bundleId: info.CFBundleIdentifier || null,
    cdhash: readCDHash(app),
    requirement,
    adhoc: isAdhocRequirement(requirement),
  };
}

function signOne(target, args) {
  const result = runCommand('codesign', [...args, target]);
  if (!result.ok) {
    const detail = (result.stderr || result.stdout || '').trim();
    throw new SignError(
      `codesign 失败：${target}${detail ? `：${detail}` : `（退出码 ${result.status}）`}`,
    );
  }
}

/**
 * 签一个 .app。
 *
 * 顺序：Contents/MacOS 下的可执行文件（--nested）→ 整个包。
 * 包签名会封住嵌套代码的签名，反过来做会让外层签名失效。
 */
export function signApp(appPath, options = {}) {
  const app = path.resolve(appPath);
  if (!app.endsWith('.app')) throw new SignError(`需要一个 .app 路径：${app}`);
  if (!fs.existsSync(app)) throw new SignError(`找不到 App：${app}`);
  if (process.platform !== 'darwin') throw new SignError('mac-sign 只支持 macOS。');

  const info = readInfoPlist(app) || {};
  const bundleId = info.CFBundleIdentifier || null;
  const identity = resolveIdentity(options);
  const warnings = [];

  let usedIdentity = identity.name;
  let adhoc = false;

  if (identity.found) {
    if (identity.keychain) {
      unlockKeychain(identity.keychain, options.password || keychainPassword(identity.keychain));
    }
  } else if (options.requireIdentity) {
    throw new SignError(
      `缺签名身份 "${identity.name}"（${identity.keychain}）。请指定已有签名身份`,
    );
  } else {
    adhoc = true;
    usedIdentity = '-';
    warnings.push(
      `没找到签名身份 "${identity.name}"，退回 ad-hoc：指定要求会绑在 cdhash 上，重建后 TCC 授权可能失效。`,
    );
  }

  const common = ['--force', '--sign', usedIdentity];
  if (!adhoc && identity.keychain) common.push('--keychain', identity.keychain);
  if (options.runtime) common.push('--options', 'runtime');
  if (options.timestamp) common.push('--timestamp');

  if (options.nested) {
    const macosDir = path.join(app, 'Contents', 'MacOS');
    if (fs.existsSync(macosDir)) {
      for (const entry of fs.readdirSync(macosDir)) {
        const target = path.join(macosDir, entry);
        if (!fs.statSync(target).isFile()) continue;
        signOne(target, common);
      }
    }
  }

  const bundleArgs = [...common];
  if (bundleId) bundleArgs.push('--identifier', bundleId);
  signOne(app, bundleArgs);

  const verified = runCommand('codesign', ['--verify', '--strict', app]);
  if (!verified.ok) {
    const detail = (verified.stderr || verified.stdout || '').trim();
    throw new SignError(`codesign --verify 失败：${detail || `退出码 ${verified.status}`}`);
  }

  const requirement = readDesignatedRequirement(app);
  if (!adhoc && isAdhocRequirement(requirement)) {
    throw new SignError(
      `身份是 "${usedIdentity}"，但指定要求退化成 cdhash（${requirement}）；检查 --keychain 与身份名是否匹配`,
    );
  }
  if (adhoc && requirement && !isAdhocRequirement(requirement)) {
    warnings.push(`ad-hoc 签名却得到非 cdhash 的指定要求：${requirement}`);
  }

  return {
    app,
    bundleId,
    identity: usedIdentity,
    keychain: adhoc ? null : identity.keychain,
    adhoc,
    cdhash: readCDHash(app),
    requirement,
    warnings,
  };
}

/** 解析命令行；不读文件、不跑命令，便于单测。 */
export function parseArgs(argv) {
  const options = {
    app: null,
    identity: null,
    keychain: null,
    searchKeychains: false,
    nested: false,
    runtime: false,
    timestamp: false,
    requireIdentity: false,
    printDr: false,
    json: false,
    help: false,
  };
  const take = (index, flag) => {
    const value = argv[index];
    if (value === undefined) throw new UsageError(`${flag} 缺少参数值`);
    return value;
  };

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--help' || arg === '-h') options.help = true;
    else if (arg === '--identity') options.identity = take((i += 1), '--identity');
    else if (arg.startsWith('--identity=')) options.identity = arg.slice('--identity='.length);
    else if (arg === '--keychain') options.keychain = take((i += 1), '--keychain');
    else if (arg.startsWith('--keychain=')) options.keychain = arg.slice('--keychain='.length);
    else if (arg === '--search-keychains') options.searchKeychains = true;
    else if (arg === '--nested') options.nested = true;
    else if (arg === '--runtime') options.runtime = true;
    else if (arg === '--timestamp') options.timestamp = true;
    else if (arg === '--require-identity') options.requireIdentity = true;
    else if (arg === '--print-dr') options.printDr = true;
    else if (arg === '--json') options.json = true;
    else if (arg.startsWith('--')) throw new UsageError(`未知参数：${arg}`);
    else if (options.app === null) options.app = arg;
    else throw new UsageError(`多余的参数：${arg}`);
  }
  return options;
}

function printResult(result) {
  const relative = path.relative(process.cwd(), result.app);
  console.log(`已签名 ${relative && !relative.startsWith('..') ? relative : result.app}`);
  console.log(`  身份     ${result.identity}${result.adhoc ? '（ad-hoc）' : ''}`);
  console.log(`  bundle   ${result.bundleId || '（Info.plist 没有 CFBundleIdentifier）'}`);
  console.log(`  cdhash   ${result.cdhash || '（读不到）'}`);
  console.log(`  指定要求 ${result.requirement || '（读不到）'}`);
}

const isMain = process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href;
if (isMain) {
  let options;
  try {
    options = parseArgs(process.argv.slice(2));
  } catch (error) {
    console.error(error.message);
    if (error instanceof UsageError) console.error(USAGE);
    process.exit(2);
  }

  if (options.help) {
    console.log(USAGE);
    process.exit(0);
  }
  if (!options.app) {
    console.error('缺 App 路径。');
    console.error(USAGE);
    process.exit(2);
  }

  try {
    if (options.printDr) {
      const info = inspectApp(options.app);
      if (options.json) {
        process.stdout.write(`${JSON.stringify(info, null, 2)}\n`);
      } else {
        console.log(`${info.bundleId || '（无 bundle id）'}  ${info.cdhash || '（无 cdhash）'}`);
        console.log(info.requirement || '（读不到指定要求）');
      }
      process.exit(info.requirement ? 0 : 1);
    }

    const result = signApp(options.app, options);
    for (const warning of result.warnings) console.error(`warn: ${warning}`);
    if (options.json) process.stdout.write(`${JSON.stringify(result, null, 2)}\n`);
    else printResult(result);
    process.exit(0);
  } catch (error) {
    if (options.json) {
      process.stdout.write(`${JSON.stringify({ ok: false, error: error.message }, null, 2)}\n`);
    } else {
      console.error(error.message);
    }
    process.exit(1);
  }
}
