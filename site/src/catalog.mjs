import { readFileSync } from 'node:fs';
export const repo = '01fe25bec239-collab/masterrl';
export const github = 'https://github.com/' + repo;
export const catalog = JSON.parse(readFileSync('../guidance/build/catalog.json'));

const places = { apple: 'Apple Silicon', nvidia: 'NVIDIA GPU', amd: 'AMD GPU', cpu: 'CPU only' };
/** Group support-matrix.yaml cells (engine × version × method × hardware) by hardware.
 * Engine names come from the file. A cell counts as verified only until it expires. */
export function hardware(cells, now = Date.now()) {
  if (
    !Array.isArray(cells) ||
    !cells.length ||
    !cells.every((c) => c?.engine && c.version && c.algorithm && c.hardware && c.label)
  )
    throw Error(
      'Every support-matrix.yaml cell needs an engine, version, method, hardware and label.',
    );
  const groups = new Map();
  for (const c of cells) {
    if (!groups.has(c.hardware))
      groups.set(c.hardware, {
        name: places[c.hardware] ?? c.hardware,
        verified: [],
        estimated: {},
      });
    const row = groups.get(c.hardware);
    const engine = c.engine + ' ' + c.version;
    if (c.label === 'Verified' && c.run && Date.parse(c.expires) > now)
      row.verified.push({ name: engine + ' · ' + c.algorithm, run: c.run });
    else (row.estimated[engine] ??= []).push(c.algorithm);
  }
  return [...groups.values()].map((row) => ({
    ...row,
    estimated: Object.entries(row.estimated).map(
      ([e, methods]) => e + ' (' + methods.join(', ') + ')',
    ),
  }));
}
// The generator writes JSON, which is valid YAML.
export const matrix = hardware(JSON.parse(readFileSync('../support-matrix.yaml', 'utf8')));

export function downloads(release) {
  if (!release || release.draft || release.prerelease) return [];
  const version = /^v?(\d+\.\d+\.\d+)$/.exec(release.tag_name)?.[1];
  if (!version) return [];
  const choices = {
    'win-x64.exe': 'Windows · x64',
    'mac-arm64.dmg': 'Mac · Apple Silicon',
    'mac-x64.dmg': 'Mac · Intel',
    'linux-x64.AppImage': 'Linux · x64 · AppImage',
    'linux-x64.deb': 'Linux · x64 · Debian',
    'linux-x64.rpm': 'Linux · x64 · RPM',
    'linux-arm64.AppImage': 'Linux · Arm64 · AppImage',
    'linux-arm64.deb': 'Linux · Arm64 · Debian',
    'linux-arm64.rpm': 'Linux · Arm64 · RPM',
  };
  return Object.entries(choices).flatMap(([suffix, label]) => {
    const name = 'MasterRL-' + version + '-' + suffix;
    const asset = release.assets.find((a) => a.name === name);
    if (!asset || !/^sha256:[a-f0-9]{64}$/.test(asset.digest)) return [];
    return [
      {
        label,
        os: suffix.split('-')[0],
        name,
        hash: asset.digest.slice(7),
        href: github + '/releases/download/' + release.tag_name + '/' + name,
      },
    ];
  });
}
export async function latest() {
  if (process.env.MRL_SITE_OFFLINE === '1') return [];
  const response = await fetch('https://api.github.com/repos/' + repo + '/releases/latest', {
    headers: process.env.GITHUB_TOKEN
      ? { Authorization: 'Bearer ' + process.env.GITHUB_TOKEN }
      : {},
    signal: AbortSignal.timeout(15000),
    redirect: 'error',
  });
  if (response.status === 404) return [];
  if (!response.ok) throw Error('Could not verify the latest release: ' + response.status);
  return downloads(await response.json());
}
