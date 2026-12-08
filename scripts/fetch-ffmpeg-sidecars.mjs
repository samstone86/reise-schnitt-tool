#!/usr/bin/env node

/**
 * Cross-platform LGPL FFmpeg/FFprobe sidecar fetcher and verifier for Tauri.
 *
 * Outputs binaries to src-tauri/binaries/:
 *   - ffmpeg-<target-triple>[.exe]
 *   - ffprobe-<target-triple>[.exe]
 *
 * Usage:
 *   node scripts/fetch-ffmpeg-sidecars.mjs [--target <triple>] [--force] [--verify-only] [--placeholder]
 */

import { spawnSync } from 'node:child_process';
import { createWriteStream } from 'node:fs';
import {
  access,
  chmod,
  copyFile,
  mkdir,
  mkdtemp,
  readdir,
  rm,
  stat,
  writeFile,
} from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { Readable } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, '..');
const BINARIES_DIR = path.join(REPO_ROOT, 'src-tauri', 'binaries');
const MACOS_BUILD_SCRIPT = path.join(__dirname, 'build-ffmpeg-lgpl-macos.sh');

const DEFAULT_WINDOWS_LGPL_URL =
  'https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-lgpl.zip';
const DEFAULT_LINUX_LGPL_URL =
  'https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-linux64-lgpl.tar.xz';

const SUPPORTED_TARGETS = new Set([
  'x86_64-pc-windows-msvc',
  'aarch64-apple-darwin',
  'x86_64-apple-darwin',
  'x86_64-unknown-linux-gnu',
]);

/**
 * Detects the Rust/Tauri target triple for the current host OS and architecture.
 * @returns {string}
 */
function detectHostTarget() {
  const { platform, arch } = process;

  if (platform === 'win32' && arch === 'x64') {
    return 'x86_64-pc-windows-msvc';
  }
  if (platform === 'darwin' && arch === 'arm64') {
    return 'aarch64-apple-darwin';
  }
  if (platform === 'darwin' && arch === 'x64') {
    return 'x86_64-apple-darwin';
  }
  if (platform === 'linux' && arch === 'x64') {
    return 'x86_64-unknown-linux-gnu';
  }

  throw new Error(
    `Unsupported host platform/architecture: ${platform}/${arch}. Pass --target <triple> explicitly.`,
  );
}

/**
 * Prints CLI usage instructions.
 */
function printUsage() {
  console.log(`Usage: node scripts/fetch-ffmpeg-sidecars.mjs [options]

Options:
  --target <triple>  Target triple (${Array.from(SUPPORTED_TARGETS).join(', ')})
  --force            Overwrite existing sidecar binaries or placeholders
  --verify-only      Verify existing sidecars without downloading or building
  --placeholder      Create non-functional placeholder files for CI Rust checks
  -h, --help         Show this help message

Environment variables:
  FFMPEG_WINDOWS_URL Override the Windows LGPL FFmpeg archive URL
  FFMPEG_LINUX_URL   Override the Linux LGPL FFmpeg archive URL
  FFMPEG_VERSION     FFmpeg version to compile on macOS (default: 7.1.1)`);
}

/**
 * Parses CLI arguments.
 * @param {string[]} argv
 * @returns {{ target: string, force: boolean, verifyOnly: boolean, placeholder: boolean, help: boolean }}
 */
function parseArgs(argv) {
  let target = '';
  let force = false;
  let verifyOnly = false;
  let placeholder = false;
  let help = false;

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--help' || arg === '-h') {
      help = true;
    } else if (arg === '--force') {
      force = true;
    } else if (arg === '--verify-only') {
      verifyOnly = true;
    } else if (arg === '--placeholder') {
      placeholder = true;
    } else if (arg === '--target') {
      const next = argv[i + 1];
      if (!next || next.startsWith('-')) {
        throw new Error('Missing value for --target.');
      }
      target = next;
      i += 1;
    } else if (arg.startsWith('--target=')) {
      target = arg.slice('--target='.length);
      if (!target) {
        throw new Error('Missing value for --target=.');
      }
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }

  if (verifyOnly && placeholder) {
    throw new Error('Cannot combine --verify-only with --placeholder.');
  }

  const resolvedTarget = target || detectHostTarget();
  if (!SUPPORTED_TARGETS.has(resolvedTarget)) {
    throw new Error(
      `Unsupported target triple "${resolvedTarget}". Supported targets: ${Array.from(SUPPORTED_TARGETS).join(', ')}.`,
    );
  }

  return {
    target: resolvedTarget,
    force,
    verifyOnly,
    placeholder,
    help,
  };
}

/**
 * Checks whether a path exists on disk.
 * @param {string} filePath
 * @returns {Promise<boolean>}
 */
async function fileExists(filePath) {
  try {
    await access(filePath);
    return true;
  } catch (error) {
    if (error && typeof error === 'object' && 'code' in error && error.code === 'ENOENT') {
      return false;
    }
    throw error;
  }
}

/**
 * Computes output binary paths for a target triple.
 * @param {string} target
 * @returns {{ ffmpeg: string, ffprobe: string, isWindows: boolean }}
 */
function getBinaryPaths(target) {
  const isWindows = target.includes('-windows-');
  const ext = isWindows ? '.exe' : '';
  return {
    ffmpeg: path.join(BINARIES_DIR, `ffmpeg-${target}${ext}`),
    ffprobe: path.join(BINARIES_DIR, `ffprobe-${target}${ext}`),
    isWindows,
  };
}

/**
 * Executes a subprocess synchronously and throws on non-zero exit.
 * @param {string} command
 * @param {string[]} args
 * @param {import('node:child_process').SpawnSyncOptions} [options]
 */
function runCommand(command, args, options = {}) {
  const result = spawnSync(command, args, {
    stdio: 'inherit',
    ...options,
  });

  if (result.error) {
    throw new Error(`Failed to execute "${command}": ${result.error.message}`);
  }
  if (result.status !== 0) {
    throw new Error(`Command "${command} ${args.join(' ')}" exited with status ${result.status}.`);
  }
}

/**
 * Downloads a URL to a local file path.
 * @param {string} url
 * @param {string} destinationPath
 */
async function downloadFile(url, destinationPath) {
  console.log(`Downloading ${url}...`);
  const response = await fetch(url, {
    redirect: 'follow',
    headers: {
      'User-Agent': 'reise-schnitt-tool-sidecar-fetcher',
    },
  });

  if (!response.ok) {
    throw new Error(`Download failed (${response.status} ${response.statusText}) for ${url}`);
  }
  if (!response.body) {
    throw new Error(`Empty response body when downloading ${url}`);
  }

  await pipeline(Readable.fromWeb(response.body), createWriteStream(destinationPath));
}

/**
 * Recursively searches a directory for a file with an exact basename.
 * @param {string} rootDir
 * @param {string} fileName
 * @returns {Promise<string | null>}
 */
async function findFileRecursive(rootDir, fileName) {
  const entries = await readdir(rootDir, { withFileTypes: true });
  for (const entry of entries) {
    const fullPath = path.join(rootDir, entry.name);
    if (entry.isFile() && entry.name.toLowerCase() === fileName.toLowerCase()) {
      return fullPath;
    }
    if (entry.isDirectory()) {
      const nested = await findFileRecursive(fullPath, fileName);
      if (nested) {
        return nested;
      }
    }
  }
  return null;
}

/**
 * Extracts a ZIP archive into a destination directory.
 * @param {string} zipPath
 * @param {string} extractDir
 */
function extractZip(zipPath, extractDir) {
  if (process.platform === 'win32') {
    const escapedZip = zipPath.replace(/'/g, "''");
    const escapedDest = extractDir.replace(/'/g, "''");
    runCommand('powershell', [
      '-NoProfile',
      '-NonInteractive',
      '-Command',
      `Expand-Archive -LiteralPath '${escapedZip}' -DestinationPath '${escapedDest}' -Force`,
    ]);
  } else {
    runCommand('unzip', ['-q', '-o', zipPath, '-d', extractDir]);
  }
}

/**
 * Fetches Windows LGPL FFmpeg and FFprobe binaries from BtbN releases.
 * @param {{ ffmpeg: string, ffprobe: string }} paths
 */
async function fetchWindowsSidecars(paths) {
  const downloadUrl = process.env.FFMPEG_WINDOWS_URL || DEFAULT_WINDOWS_LGPL_URL;
  const tempDir = await mkdtemp(path.join(os.tmpdir(), 'ffmpeg-win-lgpl-'));

  try {
    const archivePath = path.join(tempDir, 'ffmpeg-win64-lgpl.zip');
    const extractDir = path.join(tempDir, 'extracted');
    await mkdir(extractDir, { recursive: true });

    await downloadFile(downloadUrl, archivePath);
    console.log('Extracting Windows LGPL archive...');
    extractZip(archivePath, extractDir);

    const extractedFfmpeg = await findFileRecursive(extractDir, 'ffmpeg.exe');
    const extractedFfprobe = await findFileRecursive(extractDir, 'ffprobe.exe');

    if (!extractedFfmpeg || !extractedFfprobe) {
      throw new Error(
        `Could not locate ffmpeg.exe and ffprobe.exe inside extracted archive from ${downloadUrl}.`,
      );
    }

    await mkdir(BINARIES_DIR, { recursive: true });
    await copyFile(extractedFfmpeg, paths.ffmpeg);
    await copyFile(extractedFfprobe, paths.ffprobe);
    console.log(`Installed ${path.relative(REPO_ROOT, paths.ffmpeg)}`);
    console.log(`Installed ${path.relative(REPO_ROOT, paths.ffprobe)}`);
  } finally {
    await rm(tempDir, { recursive: true, force: true });
  }
}

/**
 * Fetches Linux LGPL FFmpeg and FFprobe binaries from BtbN releases.
 * @param {{ ffmpeg: string, ffprobe: string }} paths
 */
async function fetchLinuxSidecars(paths) {
  const downloadUrl = process.env.FFMPEG_LINUX_URL || DEFAULT_LINUX_LGPL_URL;
  const tempDir = await mkdtemp(path.join(os.tmpdir(), 'ffmpeg-linux-lgpl-'));

  try {
    const archivePath = path.join(tempDir, 'ffmpeg-linux64-lgpl.tar.xz');
    const extractDir = path.join(tempDir, 'extracted');
    await mkdir(extractDir, { recursive: true });

    await downloadFile(downloadUrl, archivePath);
    console.log('Extracting Linux LGPL archive...');
    runCommand('tar', ['-xJf', archivePath, '-C', extractDir]);

    const extractedFfmpeg = await findFileRecursive(extractDir, 'ffmpeg');
    const extractedFfprobe = await findFileRecursive(extractDir, 'ffprobe');

    if (!extractedFfmpeg || !extractedFfprobe) {
      throw new Error(
        `Could not locate ffmpeg and ffprobe inside extracted archive from ${downloadUrl}.`,
      );
    }

    await mkdir(BINARIES_DIR, { recursive: true });
    await copyFile(extractedFfmpeg, paths.ffmpeg);
    await copyFile(extractedFfprobe, paths.ffprobe);
    await chmod(paths.ffmpeg, 0o755);
    await chmod(paths.ffprobe, 0o755);
    console.log(`Installed ${path.relative(REPO_ROOT, paths.ffmpeg)}`);
    console.log(`Installed ${path.relative(REPO_ROOT, paths.ffprobe)}`);
  } finally {
    await rm(tempDir, { recursive: true, force: true });
  }
}

/**
 * Builds macOS LGPL FFmpeg and FFprobe from official FFmpeg sources.
 * @param {string} target
 * @param {boolean} force
 */
function fetchMacOsSidecars(target, force) {
  if (process.platform !== 'darwin') {
    throw new Error(
      `Cannot build macOS target "${target}" on host platform "${process.platform}". Run scripts/build-ffmpeg-lgpl-macos.sh on macOS.`,
    );
  }

  const args = [MACOS_BUILD_SCRIPT, '--target', target];
  if (force) {
    args.push('--force');
  }
  runCommand('bash', args, { cwd: REPO_ROOT });
}

/**
 * Creates placeholder sidecar files for CI Rust check jobs.
 * @param {{ ffmpeg: string, ffprobe: string, isWindows: boolean }} paths
 * @param {boolean} force
 */
async function writePlaceholders(paths, force) {
  await mkdir(BINARIES_DIR, { recursive: true });

  const existing = [];
  if (await fileExists(paths.ffmpeg)) {
    existing.push(path.relative(REPO_ROOT, paths.ffmpeg));
  }
  if (await fileExists(paths.ffprobe)) {
    existing.push(path.relative(REPO_ROOT, paths.ffprobe));
  }

  if (existing.length > 0 && !force) {
    throw new Error(
      `Refusing to overwrite existing sidecar file(s): ${existing.join(', ')}. Pass --force to overwrite.`,
    );
  }

  const content = paths.isWindows
    ? '@echo off\r\necho Placeholder FFmpeg sidecar for CI Rust check only. 1>&2\r\nexit /b 1\r\n'
    : '#!/usr/bin/env sh\necho "Placeholder FFmpeg sidecar for CI Rust check only." >&2\nexit 1\n';

  await writeFile(paths.ffmpeg, content, 'utf8');
  await writeFile(paths.ffprobe, content, 'utf8');

  if (!paths.isWindows) {
    await chmod(paths.ffmpeg, 0o755);
    await chmod(paths.ffprobe, 0o755);
  }

  console.warn(
    'WARNING: Created non-functional placeholder sidecar files for CI Rust compilation checks only.',
  );
  console.warn(`  - ${path.relative(REPO_ROOT, paths.ffmpeg)}`);
  console.warn(`  - ${path.relative(REPO_ROOT, paths.ffprobe)}`);
  console.warn('WARNING: Do NOT ship placeholder files in release builds.');
}

/**
 * Verifies a single binary exists, is non-empty, and (when executable on host) is strictly LGPL.
 * @param {string} binaryPath
 * @param {'ffmpeg' | 'ffprobe'} toolName
 * @param {boolean} canExecute
 */
async function verifyBinary(binaryPath, toolName, canExecute) {
  if (!(await fileExists(binaryPath))) {
    throw new Error(`Missing sidecar binary: ${path.relative(REPO_ROOT, binaryPath)}`);
  }

  const info = await stat(binaryPath);
  if (!info.isFile() || info.size === 0) {
    throw new Error(`Invalid or empty sidecar binary: ${path.relative(REPO_ROOT, binaryPath)}`);
  }

  if (!canExecute) {
    return;
  }

  const result = spawnSync(binaryPath, ['-version'], {
    encoding: 'utf8',
    timeout: 15_000,
  });

  if (result.error) {
    throw new Error(`Failed to execute ${binaryPath} -version: ${result.error.message}`);
  }
  if (result.status !== 0) {
    throw new Error(
      `${path.basename(binaryPath)} -version exited with status ${result.status}.\n${result.stderr || ''}`,
    );
  }

  const output = `${result.stdout || ''}\n${result.stderr || ''}`;
  const firstLine = output
    .split(/\r?\n/)
    .map((line) => line.trim())
    .find((line) => line.length > 0);

  const headerPattern = new RegExp(`^${toolName}\\s+version\\s+`, 'i');
  if (!firstLine || !headerPattern.test(firstLine)) {
    throw new Error(
      `Unexpected version header from ${path.basename(binaryPath)}: "${firstLine ?? '<empty>'}"`,
    );
  }

  if (/--enable-gpl\b/i.test(output)) {
    throw new Error(
      `LGPL compliance check FAILED for ${path.basename(binaryPath)}: found forbidden "--enable-gpl" flag.`,
    );
  }
  if (/--enable-nonfree\b/i.test(output)) {
    throw new Error(
      `LGPL compliance check FAILED for ${path.basename(binaryPath)}: found forbidden "--enable-nonfree" flag.`,
    );
  }

  console.log(`Verified LGPL (${toolName}): ${firstLine}`);
}

/**
 * Verifies both ffmpeg and ffprobe sidecar binaries.
 * @param {string} target
 * @param {{ ffmpeg: string, ffprobe: string }} paths
 */
async function verifySidecars(target, paths) {
  let hostTarget = '';
  try {
    hostTarget = detectHostTarget();
  } catch (error) {
    console.warn(
      `Unable to detect host target for execution check (${error instanceof Error ? error.message : String(error)}).`,
    );
  }

  const canExecute = hostTarget === target;
  await verifyBinary(paths.ffmpeg, 'ffmpeg', canExecute);
  await verifyBinary(paths.ffprobe, 'ffprobe', canExecute);

  if (!canExecute) {
    console.log(
      `Verified sidecar files exist for cross-target "${target}" (runtime -version check skipped on host "${hostTarget || `${process.platform}/${process.arch}`}").`,
    );
  }
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  if (options.help) {
    printUsage();
    return;
  }

  const paths = getBinaryPaths(options.target);

  if (options.placeholder) {
    await writePlaceholders(paths, options.force);
    return;
  }

  if (options.verifyOnly) {
    await verifySidecars(options.target, paths);
    return;
  }

  const bothExist = (await fileExists(paths.ffmpeg)) && (await fileExists(paths.ffprobe));
  if (bothExist && !options.force) {
    console.log(
      `Sidecars for "${options.target}" already exist (pass --force to re-download/rebuild).`,
    );
  } else if (options.target === 'x86_64-pc-windows-msvc') {
    await fetchWindowsSidecars(paths);
  } else if (
    options.target === 'aarch64-apple-darwin' ||
    options.target === 'x86_64-apple-darwin'
  ) {
    fetchMacOsSidecars(options.target, options.force);
  } else if (options.target === 'x86_64-unknown-linux-gnu') {
    await fetchLinuxSidecars(paths);
  } else {
    throw new Error(`Unhandled target triple: ${options.target}`);
  }

  await verifySidecars(options.target, paths);
}

main().catch((error) => {
  const message = error instanceof Error ? error.message : String(error);
  console.error(`Error: ${message}`);
  process.exitCode = 1;
});
