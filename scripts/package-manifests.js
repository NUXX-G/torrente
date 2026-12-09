// Fills the package-manager manifests in packaging/ for a release, from its SHA256SUMS.
//   node scripts/package-manifests.js <version> <SHA256SUMS> <out-dir>
// Output: Homebrew formula, Scoop manifest, winget manifests, AUR PKGBUILD (+ .SRCINFO).
// Publishing them (tap repository, bucket, winget-pkgs PR, AUR) is described in
// docs/RELEASING.md.
const fs = require('fs');
const path = require('path');
const [version, sumsFile, out] = process.argv.slice(2);
if (!version || !sumsFile || !out || !/^\d+\.\d+\.\d+$/.test(version)) {
  console.error('usage: package-manifests.js <x.y.z> <SHA256SUMS> <out-dir>');
  process.exit(1);
}
const sums = {};
for (const line of fs.readFileSync(sumsFile, 'utf8').split(/\r?\n/)) {
  const m = line.match(/^([0-9a-f]{64})\s+\*?(\S+)$/);
  if (m) sums[m[2]] = m[1];
}
const need = (platform, ext) => {
  const f = `torrente-${version}-${platform}.${ext}`;
  if (!sums[f]) throw new Error(`${f} is not in ${sumsFile}`);
  return sums[f];
};
const vars = {
  VERSION: version,
  SHA_MACOS: need('macos-universal', 'tar.gz'),
  SHA_LINUX_X86_64: need('x86_64-linux', 'tar.gz'),
  SHA_LINUX_AARCH64: need('aarch64-linux', 'tar.gz'),
  SHA_WINDOWS_X86_64: need('x86_64-windows', 'zip'),
  SHA_WINDOWS_WINGET: need('x86_64-windows-winget', 'zip'),
};
vars.SHA_WINDOWS_X86_64_UPPER = vars.SHA_WINDOWS_X86_64.toUpperCase();
vars.SHA_WINDOWS_WINGET_UPPER = vars.SHA_WINDOWS_WINGET.toUpperCase();
const root = path.join(__dirname, '..');
const fill = (src, dst) => {
  let text = fs.readFileSync(path.join(root, 'packaging', src), 'utf8');
  text = text.replace(/@([A-Z0-9_]+)@/g, (all, k) => {
    if (!(k in vars)) throw new Error(`${src}: unknown field ${all}`);
    return vars[k];
  });
  fs.mkdirSync(path.dirname(path.join(out, dst)), { recursive: true });
  fs.writeFileSync(path.join(out, dst), text);
  return text;
};
fill('homebrew/torrente.rb', 'homebrew/Formula/torrente.rb');
fill('scoop/torrente.json', 'scoop/bucket/torrente.json');
JSON.parse(fs.readFileSync(path.join(out, 'scoop/bucket/torrente.json'), 'utf8'));
const w = `winget/manifests/t/Torrente/Torrente/${version}`;
for (const f of ['Torrente.Torrente.yaml', 'Torrente.Torrente.installer.yaml', 'Torrente.Torrente.locale.en-US.yaml']) {
  fill(`winget/${f}`, `${w}/${f}`);
}
fill('aur/PKGBUILD', 'aur/PKGBUILD');
// .SRCINFO, as `makepkg --printsrcinfo` would write it for this PKGBUILD.
const url = 'https://github.com/NUXX-G/torrente';
fs.writeFileSync(path.join(out, 'aur/.SRCINFO'), [
  'pkgbase = torrente-bin',
  '\tpkgdesc = Private BitTorrent client: I2P first, the normal network when you choose',
  `\tpkgver = ${version}`,
  '\tpkgrel = 1',
  `\turl = ${url}`,
  '\tarch = x86_64',
  '\tarch = aarch64',
  '\tlicense = MIT',
  '\toptdepends = clamav: local antimalware scan of finished downloads',
  '\tprovides = torrente',
  '\tconflicts = torrente',
  '\toptions = !strip',
  '\toptions = !debug',
  `\tsource_x86_64 = ${url}/releases/download/v${version}/torrente-${version}-x86_64-linux.tar.gz`,
  `\tsha256sums_x86_64 = ${vars.SHA_LINUX_X86_64}`,
  `\tsource_aarch64 = ${url}/releases/download/v${version}/torrente-${version}-aarch64-linux.tar.gz`,
  `\tsha256sums_aarch64 = ${vars.SHA_LINUX_AARCH64}`,
  '',
  'pkgname = torrente-bin',
  '',
].join('\n'));
console.log(`manifests for ${version} written to ${out}`);
