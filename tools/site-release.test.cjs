// Run with: node --test tools/site-release.test.cjs (no dependencies).
const assert = require("node:assert/strict");
const { mkdtempSync, readFileSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join, resolve } = require("node:path");
const { spawnSync } = require("node:child_process");
const { test } = require("node:test");
const { runInNewContext } = require("node:vm");
const { escapeHtml, renderRelease } = require("./site-release.cjs");

const html = readFileSync(resolve(__dirname, "../site/index.html"), "utf8");
const script = readFileSync(resolve(__dirname, "../site/main.js"), "utf8");
const fallback = "https://github.com/SilasVogt/newtopo/releases/latest";
const formats = [
  "windows-x64-setup.exe", "macos-arm64.dmg", "linux-x86_64.AppImage",
  "windows-x64.zip", "linux-amd64.deb", "linux-x86_64.tar.gz",
];
const makeAsset = (name) => ({
  name, state: "uploaded",
  browser_download_url: `https://github.com/SilasVogt/newtopo/releases/download/v9.8.7/${name}`,
});
const release = {
  tag_name: "v9.8.7", draft: false, prerelease: false,
  assets: formats.map((format) => makeAsset(`newtopo-9.8.7-${format}`)),
};

function links(output) {
  return [...output.matchAll(/data-release-asset="[^"]+" href="([^"]+)"/g)].map((match) => match[1]);
}

function render(data) {
  const warnings = [];
  return { output: renderRelease(html, data, (warning) => warnings.push(warning)), warnings };
}

function assertFallback(output) {
  assert.equal(output, html);
  assert.match(output, /data-release-version>The latest build<\/span>/);
  assert.deepEqual(links(output), Array(6).fill(fallback));
}

test("committed HTML has no version and six working release-page fallbacks", () => {
  assertFallback(html);
  assert.doesNotMatch(html, /Version \d|\bv\d+\.\d+|releases\/download\//);
});

test("browser enhancements make no release-data request", () => {
  runInNewContext(script, {
    document: { querySelector: () => null, querySelectorAll: () => [], getElementById: () => null },
    navigator: {}, window: {},
    fetch: () => assert.fail("browser must not fetch release metadata"),
    XMLHttpRequest: () => assert.fail("browser must not request release metadata"),
  });
  assert.doesNotMatch(script, /api\.github\.com|\bfetch\s*\(|\bXMLHttpRequest\b/);
});

test("published stable release fills the label and all six static package links", () => {
  const { output, warnings } = render(release);
  assert.match(output, /data-release-version>Version 9\.8\.7<\/span>/);
  assert.deepEqual(links(output), release.assets.map((asset) => asset.browser_download_url));
  assert.deepEqual(warnings, []);
});

test("rendering the same release twice is idempotent", () => {
  const first = render(release).output;
  assert.equal(renderRelease(first, release), first);
});

test("rendering a different release resets a missing asset instead of retaining a stale URL", () => {
  const next = {
    ...release, tag_name: "v9.8.8",
    assets: release.assets.slice(0, -1).map((asset) => ({
      ...asset, name: asset.name.replaceAll("9.8.7", "9.8.8"),
      browser_download_url: asset.browser_download_url.replaceAll("9.8.7", "9.8.8"),
    })),
  };
  const warnings = [];
  const output = renderRelease(render(release).output, next, (warning) => warnings.push(warning));
  assert.equal(output, render(next).output);
  assert.match(output, /data-release-version>Version 9\.8\.8<\/span>/);
  assert.deepEqual(links(output), [...next.assets.map((asset) => asset.browser_download_url), fallback]);
  assert.doesNotMatch(output, /9\.8\.7/);
  assert.equal(warnings.length, 1);
});

test("an invalid release resets previously rendered version and asset links", () => {
  const warnings = [];
  assertFallback(renderRelease(render(release).output, null, (warning) => warnings.push(warning)));
  assert.equal(warnings.length, 1);
});

test("unexpected asset keys including object prototype names keep their fallback", () => {
  for (const key of ["constructor", "toString", "__proto__", "unknown-format"]) {
    const input = html.replace('data-release-asset="windows-installer"', `data-release-asset="${key}"`);
    const output = renderRelease(input, release);
    assert.equal(links(output)[0], fallback);
    assert.deepEqual(links(output).slice(1), release.assets.slice(1).map((asset) => asset.browser_download_url));
  }
});

test("all package names match exactly, with debug and other-version decoys first", () => {
  const decoys = formats.flatMap((format) => [
    makeAsset(`newtopo-9.8.7-debug-${format}`),
    makeAsset(`newtopo-1.0.0-${format}`),
    makeAsset(`other-app-9.8.7-${format}`),
  ]);
  const valid = render({ ...release, assets: [...decoys, ...release.assets] });
  assert.deepEqual(links(valid.output), release.assets.map((asset) => asset.browser_download_url));
  const missing = render({ ...release, assets: decoys });
  assert.deepEqual(links(missing.output), Array(6).fill(fallback));
  assert.equal(missing.warnings.length, 6);
});

test("missing, incomplete, unrelated or foreign-host assets keep individual fallbacks", () => {
  const assets = release.assets.map((asset) => ({ ...asset }));
  assets[1].state = "new";
  assets[2].name = "other-app-linux-x86_64.AppImage";
  assets[3].browser_download_url = "https://example.com/newtopo.zip";
  assets[4].name = "newtopo-1.0.0-linux-amd64.deb";
  assets.pop();
  const { output, warnings } = render({ ...release, assets: [null, {}, ...assets] });
  assert.equal(links(output)[0], release.assets[0].browser_download_url);
  assert.deepEqual(links(output).slice(1), Array(5).fill(fallback));
  assert.equal(warnings.length, 5);
});

test("drafts, prereleases and malformed metadata keep the fallback and warn", () => {
  for (const data of [
    { ...release, draft: true }, { ...release, prerelease: true },
    { ...release, draft: undefined }, { ...release, prerelease: "false" },
    { ...release, tag_name: "v9.8.7-rc.1" }, { ...release, tag_name: "unexpected" },
    { ...release, tag_name: 987 }, { ...release, tag_name: ["v9.8.7"] },
    { ...release, assets: null },
    {}, [], null, false, "invalid",
  ]) {
    const { output, warnings } = render(data);
    assertFallback(output);
    assert.equal(warnings.length, 1);
  }
});

test("HTML escaping covers text and quoted attributes", () => {
  assert.equal(escapeHtml('&<>"\''), "&amp;&lt;&gt;&quot;&#39;");
});

test("injected tags and asset URLs cannot enter the generated HTML", () => {
  assertFallback(render({ ...release, tag_name: 'v9.8.7"><script>alert(1)</script>' }).output);
  for (const url of [
    'https://github.com/SilasVogt/newtopo/releases/download/v9.8.7/x" onclick="alert(1)',
    "https://github.com.evil.example/SilasVogt/newtopo/releases/download/v9.8.7/newtopo-9.8.7-windows-x64-setup.exe",
    "javascript:alert(1)",
    `${release.assets[0].browser_download_url}?x=1&y=2`,
  ]) {
    const assets = [{ ...release.assets[0], browser_download_url: url }, ...release.assets.slice(1)];
    const { output, warnings } = render({ ...release, assets });
    assert.equal(links(output)[0], fallback);
    assert.deepEqual(links(output).slice(1), release.assets.slice(1).map((asset) => asset.browser_download_url));
    assert.equal(warnings.length, 1);
    assert.doesNotMatch(output, /onclick=|<script>alert/);
  }
});

test("CLI reads release JSON and writes static HTML", () => {
  const dir = mkdtempSync(join(tmpdir(), "newtopo-site-"));
  try {
    const htmlPath = join(dir, "index.html");
    const jsonPath = join(dir, "release.json");
    writeFileSync(htmlPath, html);
    writeFileSync(jsonPath, JSON.stringify(release));
    const result = spawnSync(process.execPath, [resolve(__dirname, "site-release.cjs"), htmlPath, jsonPath]);
    assert.equal(result.status, 0, result.stderr.toString());
    assert.equal(readFileSync(htmlPath, "utf8"), render(release).output);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("CLI keeps the fallback and succeeds for failed, empty or malformed lookup data", () => {
  const dir = mkdtempSync(join(tmpdir(), "newtopo-site-"));
  try {
    const htmlPath = join(dir, "index.html");
    const jsonPath = join(dir, "release.json");
    // Missing file models a failed lookup; null is the workflow's failure sentinel.
    for (const data of [undefined, "null", "", "{invalid JSON", '{"message":"rate limited"}']) {
      writeFileSync(htmlPath, html);
      if (data !== undefined) writeFileSync(jsonPath, data);
      const result = spawnSync(process.execPath, [resolve(__dirname, "site-release.cjs"), htmlPath, jsonPath]);
      assert.equal(result.status, 0, result.stderr.toString());
      assert.match(result.stderr.toString(), /Warning:/);
      assertFallback(readFileSync(htmlPath, "utf8"));
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
