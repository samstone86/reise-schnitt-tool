#!/usr/bin/env node
/**
 * Synchronizes and bumps the desktop app version across:
 * - package.json
 * - src-tauri/tauri.conf.json
 * - Cargo.toml ([workspace.package])
 *
 * Usage:
 *   node scripts/bump-version.mjs --bump patch|minor|major
 *   node scripts/bump-version.mjs --version 1.2.3
 *   node scripts/bump-version.mjs --ref refs/heads/master --run-number 13
 */

import { readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(SCRIPT_DIR, '..');

const PACKAGE_JSON_PATH = path.join(REPO_ROOT, 'package.json');
const TAURI_CONF_PATH = path.join(REPO_ROOT, 'src-tauri', 'tauri.conf.json');
const CARGO_TOML_PATH = path.join(REPO_ROOT, 'Cargo.toml');

const SEMVER_RE = /^(\d+)\.(\d+)\.(\d+)$/;

/**
 * Parses CLI flags into an options object.
 * @param {string[]} argv
 */
function parseArgs(argv) {
  /** @type {{ version: string | null, ref: string | null, runNumber: string | null, bump: string | null }} */
  const opts = { version: null, ref: null, runNumber: null, bump: null };

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--version' && i + 1 < argv.length) {
      opts.version = argv[++i];
    } else if (arg === '--ref' && i + 1 < argv.length) {
      opts.ref = argv[++i];
    } else if (arg === '--run-number' && i + 1 < argv.length) {
      opts.runNumber = argv[++i];
    } else if (arg === '--bump' && i + 1 < argv.length) {
      opts.bump = argv[++i];
    } else if (arg === '--help' || arg === '-h') {
      console.log(
        'Usage: node scripts/bump-version.mjs [--bump patch|minor|major | --version X.Y.Z | --ref <git-ref> --run-number <N>]',
      );
      process.exit(0);
    } else {
      throw new Error(`Unknown or incomplete argument: ${arg}`);
    }
  }

  return opts;
}

/**
 * Parses a strict numeric `MAJOR.MINOR.PATCH` string (required by Windows MSI / WiX).
 * @param {string} raw
 * @returns {[number, number, number]}
 */
function parseSemver(raw) {
  const match = SEMVER_RE.exec(raw.trim());
  if (!match) {
    throw new Error(`Invalid numeric SemVer "${raw}" (expected MAJOR.MINOR.PATCH).`);
  }
  return [Number(match[1]), Number(match[2]), Number(match[3])];
}

/**
 * Computes the target version string from current version and CLI options.
 * @param {string} currentVersion
 * @param {{ version: string | null, ref: string | null, runNumber: string | null, bump: string | null }} opts
 * @returns {string}
 */
function resolveTargetVersion(currentVersion, opts) {
  const [major, minor, patch] = parseSemver(currentVersion);

  if (opts.version) {
    parseSemver(opts.version);
    return opts.version.trim();
  }

  if (opts.ref && opts.ref.startsWith('refs/tags/v')) {
    const tagVersion = opts.ref.slice('refs/tags/v'.length);
    if (SEMVER_RE.test(tagVersion)) {
      return tagVersion;
    }
  }

  if (opts.runNumber !== null) {
    const num = Number.parseInt(opts.runNumber, 10);
    if (!Number.isInteger(num) || num < 0 || num > 65535) {
      throw new Error(
        `Invalid --run-number "${opts.runNumber}" (expected integer 0..65535 for MSI compatibility).`,
      );
    }
    return `${major}.${minor}.${num}`;
  }

  if (opts.bump) {
    if (opts.bump === 'major') {
      return `${major + 1}.0.0`;
    }
    if (opts.bump === 'minor') {
      return `${major}.${minor + 1}.0`;
    }
    if (opts.bump === 'patch') {
      return `${major}.${minor}.${patch + 1}`;
    }
    throw new Error(`Unsupported --bump value "${opts.bump}" (expected patch, minor, or major).`);
  }

  return `${major}.${minor}.${patch + 1}`;
}

/**
 * Updates `"version": "..."` in a JSON file while preserving formatting.
 * @param {string} filePath
 * @param {string} nextVersion
 */
async function updateJsonVersion(filePath, nextVersion) {
  const content = await readFile(filePath, 'utf8');
  const updated = content.replace(/("version"\s*:\s*")[^"]+(")/, `$1${nextVersion}$2`);
  if (updated === content) {
    const parsed = JSON.parse(content);
    if (parsed.version !== nextVersion) {
      throw new Error(`Could not locate "version" field in ${path.relative(REPO_ROOT, filePath)}.`);
    }
    return;
  }
  await writeFile(filePath, updated, 'utf8');
}

/**
 * Updates `version = "..."` inside `[workspace.package]` of Cargo.toml.
 * @param {string} filePath
 * @param {string} nextVersion
 */
async function updateCargoWorkspaceVersion(filePath, nextVersion) {
  const content = await readFile(filePath, 'utf8');
  const updated = content.replace(
    /(\[workspace\.package\][\s\S]*?\bversion\s*=\s*")[^"]+(")/,
    `$1${nextVersion}$2`,
  );
  if (updated === content) {
    if (!content.includes(`version = "${nextVersion}"`)) {
      throw new Error(
        `Could not locate [workspace.package] version in ${path.relative(REPO_ROOT, filePath)}.`,
      );
    }
    return;
  }
  await writeFile(filePath, updated, 'utf8');
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  const pkgRaw = await readFile(PACKAGE_JSON_PATH, 'utf8');
  const pkg = JSON.parse(pkgRaw);
  const currentVersion = String(pkg.version || '0.1.0');
  const nextVersion = resolveTargetVersion(currentVersion, opts);

  await updateJsonVersion(PACKAGE_JSON_PATH, nextVersion);
  await updateJsonVersion(TAURI_CONF_PATH, nextVersion);
  await updateCargoWorkspaceVersion(CARGO_TOML_PATH, nextVersion);

  console.log(`Version updated: ${currentVersion} -> ${nextVersion}`);
}

main().catch((err) => {
  console.error(`Error: ${err instanceof Error ? err.message : String(err)}`);
  process.exit(1);
});
