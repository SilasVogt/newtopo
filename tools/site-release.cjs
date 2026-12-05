// Fill static HTML at deploy time. No dependencies or network requests here.
// Usage: node tools/site-release.cjs <index.html> <GitHub release JSON file>
const { readFileSync, writeFileSync } = require("node:fs");

const fallbackUrl = "https://github.com/SilasVogt/newtopo/releases/latest";
const versionPattern = /(<span\b[^>]*\bdata-release-version>)[^<]*(<\/span>)/g;
const assetPattern = /(<a\b[^>]*\bdata-release-asset="([^"]+)"[^>]*\bhref=")[^"]*(")/g;

const assetSuffixes = {
  "windows-installer": "windows-x64-setup.exe",
  "windows-zip": "windows-x64.zip",
  "mac-dmg": "macos-arm64.dmg",
  "linux-appimage": "linux-x86_64.AppImage",
  "linux-deb": "linux-amd64.deb",
  "linux-tar": "linux-x86_64.tar.gz",
};

function escapeHtml(value) {
  const entities = { "&": "&amp;", '"': "&quot;", "'": "&#39;", "<": "&lt;", ">": "&gt;" };
  return value.replace(/[&"'<>]/g, (char) => entities[char]);
}

function renderRelease(html, release, warn = console.warn) {
  // Rendering may receive HTML filled by an earlier run; never retain its metadata.
  html = html.replace(versionPattern, (_, start, end) => `${start}The latest build${end}`)
    .replace(assetPattern, (_, start, format, end) => `${start}${fallbackUrl}${end}`);

  if (!release || release.draft !== false || release.prerelease !== false ||
      typeof release.tag_name !== "string" || !/^v\d+\.\d+\.\d+$/.test(release.tag_name) ||
      !Array.isArray(release.assets)) {
    warn("Warning: no valid published stable release; keeping static release-page fallbacks.");
    return html;
  }

  const version = release.tag_name.slice(1);
  const urls = Object.create(null);
  for (const [format, suffix] of Object.entries(assetSuffixes)) {
    const name = `newtopo-${version}-${suffix}`;
    const url = `https://github.com/SilasVogt/newtopo/releases/download/${release.tag_name}/${name}`;
    const asset = release.assets.find((asset) => asset && asset.name === name &&
      asset.state === "uploaded" && asset.browser_download_url === url);
    if (asset) urls[format] = asset.browser_download_url;
    else warn(`Warning: missing or invalid ${name}; keeping its release-page fallback.`);
  }

  return html.replace(versionPattern,
    (_, start, end) => `${start}${escapeHtml(`Version ${version}`)}${end}`)
    .replace(assetPattern,
      (original, start, format, end) => Object.hasOwn(urls, format)
        ? `${start}${escapeHtml(urls[format])}${end}` : original);
}

if (require.main === module) {
  const [htmlPath, releasePath] = process.argv.slice(2);
  if (!htmlPath || !releasePath) {
    console.error("Usage: node tools/site-release.cjs <index.html> <GitHub release JSON file>");
    process.exitCode = 1;
  } else {
    let release = null;
    try {
      release = JSON.parse(readFileSync(releasePath, "utf8"));
    } catch {
      console.warn("Warning: release lookup data is unreadable or invalid JSON.");
    }
    const html = readFileSync(htmlPath, "utf8");
    writeFileSync(htmlPath, renderRelease(html, release));
  }
}

module.exports = { escapeHtml, renderRelease };
