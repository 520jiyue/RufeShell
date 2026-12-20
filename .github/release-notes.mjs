import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

export function extractChangelogSection(changelogText, version) {
  const normalized = version.replace(/^v/i, '').trim();
  if (!normalized) return '';

  const lines = changelogText.replace(/\r\n/g, '\n').split('\n');
  const headingPattern = new RegExp(`^##\\s+v?${escapeRegExp(normalized)}(?:\\s|$)`, 'i');
  const startIndex = lines.findIndex(line => headingPattern.test(line.trim()));
  if (startIndex === -1) return '';

  const sectionLines = [];
  for (let i = startIndex + 1; i < lines.length; i += 1) {
    const line = lines[i];
    if (/^##\s+/.test(line.trim())) break;
    sectionLines.push(line);
  }

  while (sectionLines.length > 0 && sectionLines[0].trim() === '') {
    sectionLines.shift();
  }
  while (
    sectionLines.length > 0 &&
    (sectionLines[sectionLines.length - 1].trim() === '' ||
      sectionLines[sectionLines.length - 1].trim() === '---')
  ) {
    sectionLines.pop();
  }

  return sectionLines.join('\n').trim();
}

export function buildReleaseBody({
  version,
  changelogPath = path.resolve('CHANGELOG.md'),
  repository = process.env.GITHUB_REPOSITORY ?? '520jiyue/RufeShell',
  previousTag = '',
} = {}) {
  const normalized = version.replace(/^v/i, '').trim();
  const tag = `v${normalized}`;

  let section = '';
  if (fs.existsSync(changelogPath)) {
    const changelogText = fs.readFileSync(changelogPath, 'utf8');
    section = extractChangelogSection(changelogText, normalized);
  }

  const parts = [];
  if (section) {
    parts.push(section);
  } else {
    parts.push(
      `### Release ${tag}\n\nSee [CHANGELOG.md](https://github.com/${repository}/blob/${tag}/CHANGELOG.md) for the full list of changes.\n\n完整更新说明请查看 [CHANGELOG.md](https://github.com/${repository}/blob/${tag}/CHANGELOG.md)。`,
    );
  }

  const compareLine = previousTag
    ? `\n\n**Full Changelog**: https://github.com/${repository}/compare/${previousTag}...${tag}`
    : '';

  parts.push(
    `---\n\n### Downloads & Install Notes / 下载与安装说明\n\n` +
      `- **Windows**: x64/ARM64 NSIS installers and an x64 portable archive.\n` +
      `- **Linux**: Debian (\`.deb\`) package for x64 systems.\n` +
      `- **macOS**: Apple Silicon and Intel \`.dmg\` installers and \`.app.tar.gz\` archives (ad-hoc signed without Apple notarization; on first launch allow via **System Settings → Privacy & Security → Open Anyway**, or run \`xattr -cr /Applications/RufeShell.app\`).\n\n` +
      `Windows 安装包支持直接安装；macOS 为本地 ad-hoc 签名（未经 Apple 公证），首次打开若提示无法验证开发者，请在「系统设置 → 隐私与安全性」点击「仍要打开」或执行 \`xattr -cr /Applications/RufeShell.app\`。` +
      compareLine,
  );

  return parts.join('\n\n');
}

function parseArgs(argv) {
  const args = {};
  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (token === '--version' && argv[i + 1]) args.version = argv[++i];
    else if (token === '--changelog' && argv[i + 1]) args.changelog = argv[++i];
    else if (token === '--previous-tag' && argv[i + 1]) args.previousTag = argv[++i];
    else if (token === '--github-output') {
      if (argv[i + 1] && !argv[i + 1].startsWith('--')) args.githubOutput = argv[++i];
      else args.githubOutput = process.env.GITHUB_OUTPUT;
    } else if (token === '--output' && argv[i + 1]) args.output = argv[++i];
  }
  return args;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const args = parseArgs(process.argv.slice(2));
  const version = args.version ?? JSON.parse(fs.readFileSync('src-tauri/tauri.conf.json', 'utf8')).version;
  const body = buildReleaseBody({
    version,
    changelogPath: args.changelog ? path.resolve(args.changelog) : path.resolve('CHANGELOG.md'),
    previousTag: args.previousTag ?? '',
  });

  if (args.output) {
    fs.writeFileSync(args.output, `${body}\n`, 'utf8');
  }
  if (args.githubOutput) {
    const delimiter = `RELEASE_NOTES_${crypto.randomBytes(8).toString('hex')}`;
    fs.appendFileSync(args.githubOutput, `body<<${delimiter}\n${body}\n${delimiter}\n`, 'utf8');
  }
  if (!args.output && !args.githubOutput) {
    process.stdout.write(`${body}\n`);
  }
}
