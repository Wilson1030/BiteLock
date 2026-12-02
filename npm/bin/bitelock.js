#!/usr/bin/env node
"use strict";

const { spawnSync } = require("node:child_process");
const crypto = require("node:crypto");
const fs = require("node:fs");
const http = require("node:http");
const https = require("node:https");
const os = require("node:os");
const path = require("node:path");

const pkg = require("../package.json");

const TARGET_MAP = {
  "darwin:arm64": { target: "aarch64-apple-darwin", ext: "tar.gz", bin: "bitelock" },
  "darwin:x64": { target: "x86_64-apple-darwin", ext: "tar.gz", bin: "bitelock" },
  "linux:x64": { target: "x86_64-unknown-linux-gnu", ext: "tar.gz", bin: "bitelock" },
  "linux:arm64": { target: "aarch64-unknown-linux-gnu", ext: "tar.gz", bin: "bitelock" },
  "win32:x64": { target: "x86_64-pc-windows-msvc", ext: "zip", bin: "bitelock.exe" },
};

function resolvePlatformTarget() {
  const key = `${process.platform}:${process.arch}`;
  const entry = TARGET_MAP[key];
  if (!entry) {
    console.error(
      `bitelock: unsupported platform/architecture '${key}'. Supported: ${Object.keys(TARGET_MAP).join(", ")}`
    );
    process.exit(1);
  }
  return entry;
}

function runBinary(binPath, args) {
  const result = spawnSync(binPath, args, {
    stdio: "inherit",
    windowsHide: false,
  });
  if (result.error) {
    console.error(`bitelock: failed to execute '${binPath}': ${result.error.message}`);
    process.exit(1);
  }
  if (result.signal) {
    process.kill(process.pid, result.signal);
    return;
  }
  process.exit(result.status === null ? 1 : result.status);
}

function downloadBuffer(url, redirectsRemaining = 5) {
  return new Promise((resolve, reject) => {
    const client = url.startsWith("http://") ? http : https;
    const req = client.get(
      url,
      { headers: { "User-Agent": `bitelock-npm/${pkg.version}` } },
      (res) => {
        if (
          res.statusCode >= 300 &&
          res.statusCode < 400 &&
          res.headers.location
        ) {
          res.resume();
          if (redirectsRemaining <= 0) {
            reject(new Error(`Too many redirects fetching ${url}`));
            return;
          }
          const nextUrl = new URL(res.headers.location, url).toString();
          resolve(downloadBuffer(nextUrl, redirectsRemaining - 1));
          return;
        }
        if (res.statusCode !== 200) {
          res.resume();
          reject(new Error(`HTTP ${res.statusCode} fetching ${url}`));
          return;
        }
        const chunks = [];
        res.on("data", (chunk) => chunks.push(chunk));
        res.on("end", () => resolve(Buffer.concat(chunks)));
        res.on("error", reject);
      }
    );
    req.on("error", reject);
  });
}

function parseSha256(checksumText, archiveName) {
  const lines = checksumText.split(/\r?\n/);
  for (const line of lines) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    const match = trimmed.match(/^([a-fA-F0-9]{64})\s+\*?(.+)$/);
    if (match && path.basename(match[2].trim()) === archiveName) {
      return match[1].toLowerCase();
    }
  }
  throw new Error(`SHA-256 entry for '${archiveName}' not found in checksum file.`);
}

function extractArchive(archivePath, destDir, ext) {
  if (ext === "tar.gz") {
    const res = spawnSync("tar", ["-xzf", archivePath, "-C", destDir], {
      encoding: "utf8",
    });
    if (res.error) {
      throw new Error(`tar extraction failed to start: ${res.error.message}`);
    }
    if (res.status !== 0) {
      const detail = (res.stderr || res.stdout || "").trim();
      throw new Error(
        `tar extraction failed with exit code ${res.status}${detail ? `: ${detail}` : ""}`
      );
    }
  } else if (ext === "zip") {
    const escapedZip = archivePath.replace(/'/g, "''");
    const escapedDest = destDir.replace(/'/g, "''");
    const psCmd = `Add-Type -AssemblyName System.IO.Compression.FileSystem; [System.IO.Compression.ZipFile]::ExtractToDirectory('${escapedZip}', '${escapedDest}')`;
    const res = spawnSync(
      "powershell",
      ["-NoProfile", "-NonInteractive", "-Command", psCmd],
      { encoding: "utf8" }
    );
    if (res.error) {
      throw new Error(`zip extraction failed to start powershell: ${res.error.message}`);
    }
    if (res.status !== 0) {
      const detail = (res.stderr || res.stdout || "").trim();
      throw new Error(
        `zip extraction failed with exit code ${res.status}${detail ? `: ${detail}` : ""}`
      );
    }
  } else {
    throw new Error(`Unsupported archive extension: ${ext}`);
  }
}

async function ensureCachedBinary({ target, ext, bin }) {
  const tag = `v${pkg.version}`;
  const stem = `bitelock-${tag}-${target}`;
  const archiveName = `${stem}.${ext}`;
  const cacheDir =
    process.env.BITELOCK_CACHE_DIR ||
    path.join(os.homedir(), ".cache", "bitelock", tag, target);
  const cachedBin = path.join(cacheDir, bin);

  if (fs.existsSync(cachedBin)) {
    return cachedBin;
  }

  const baseUrl =
    process.env.BITELOCK_RELEASE_BASE_URL ||
    `https://github.com/Wilson1030/bitelock/releases/download/${tag}`; // CHANGED
  const archiveUrl = `${baseUrl}/${archiveName}`;
  const shaUrl = `${baseUrl}/${archiveName}.sha256`;

  const [archiveBuf, shaBuf] = await Promise.all([
    downloadBuffer(archiveUrl),
    downloadBuffer(shaUrl),
  ]);

  const expectedHash = parseSha256(shaBuf.toString("utf8"), archiveName);
  const actualHash = crypto.createHash("sha256").update(archiveBuf).digest("hex").toLowerCase();
  if (actualHash !== expectedHash) {
    throw new Error(
      `SHA-256 verification failed for ${archiveName}: expected ${expectedHash}, got ${actualHash}`
    );
  }

  fs.mkdirSync(cacheDir, { recursive: true });
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "bitelock-npm-"));
  const archivePath = path.join(tmpDir, archiveName);

  try {
    fs.writeFileSync(archivePath, archiveBuf);
    extractArchive(archivePath, tmpDir, ext);

    const extractedBin = path.join(tmpDir, stem, bin);
    const fallbackBin = path.join(tmpDir, bin);
    const sourceBin = fs.existsSync(extractedBin) ? extractedBin : fallbackBin;
    if (!fs.existsSync(sourceBin)) {
      throw new Error(`Extracted archive did not contain '${bin}'`);
    }

    fs.copyFileSync(sourceBin, cachedBin);
    if (process.platform !== "win32") {
      fs.chmodSync(cachedBin, 0o755);
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }

  return cachedBin;
}

async function main() {
  const args = process.argv.slice(2);
  const overridePath = process.env.BITELOCK_BINARY_PATH;

  if (overridePath && overridePath.trim() !== "") {
    if (!fs.existsSync(overridePath)) {
      console.error(`bitelock: BITELOCK_BINARY_PATH does not exist: ${overridePath}`);
      process.exit(1);
    }
    runBinary(overridePath, args);
    return;
  }

  const platformInfo = resolvePlatformTarget();
  try {
    const binPath = await ensureCachedBinary(platformInfo);
    runBinary(binPath, args);
  } catch (err) {
    console.error(`bitelock: ${err.message}`);
    process.exit(1);
  }
}

main();
