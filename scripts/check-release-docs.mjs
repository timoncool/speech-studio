import assert from 'node:assert/strict';
import { readFileSync, statSync } from 'node:fs';
import { localPages, PACKAGES } from './build-pages.mjs';
import { ORDER, STRINGS } from '../docs/site/strings.mjs';
import { STUDIO } from '../docs/site/studio.mjs';
import { load, validate } from './check-tools-guide-locales.mjs';

const root = new URL('../', import.meta.url);
const read = path => readFileSync(new URL(path, root), 'utf8').replaceAll('\r\n', '\n');
const json = path => JSON.parse(read(path));
const version = json('desktop/src-tauri/tauri.conf.json').version;
const repo = 'https://github.com/timoncool/speech-studio';
assert.equal(STUDIO.repo, repo);
assert.equal(STUDIO.site, 'https://timoncool.github.io/speech-studio/');
assert.equal(read('desktop/src-tauri/Cargo.toml').match(/^version = "([^"]+)"/m)?.[1], version);
const guides = load();
assert.deepEqual(validate(guides), []);
const guideNames = new Set(guides.topics);
const userGuide = read('docs/USER-GUIDE.md');
assert.match(userGuide, /^\| Windows 10\/11 x64 \| Standard \|/m);
assert.match(userGuide, /^\| macOS 13\+ on Apple silicon \| Experimental \|/m);
assert.match(userGuide, /^\| Linux x86-64 \| Experimental \|/m);
const remoteDocs = new Map([
  [`${repo}#readme`, 'README.md'],
  [`${repo}/releases/latest`, null],
  [STUDIO.site, 'docs/index.html'],
  [`${repo}/blob/main/docs/USER-GUIDE.md#availability`, 'docs/USER-GUIDE.md#availability'],
  ['https://raw.githubusercontent.com/timoncool/speech-studio/main/docs/mcp-skill.md', 'docs/mcp-skill.md'],
]);
for (const file of ['docs/USER-GUIDE.md', 'docs/PORT-CONTRACT.md', 'docs/mcp-skill.md', 'llms.txt']) {
  const source = read(file);
  for (const [, topic] of source.matchAll(/studio:\/\/guide\/([a-z-]+)/g)) {
    assert.ok(guideNames.has(topic), `${file}: unknown guide ${topic}`);
  }
  for (const [, target] of source.matchAll(/\]\(([^)]+)\)/g)) {
    const remote = remoteDocs.has(target);
    const path = remote ? remoteDocs.get(target) : target;
    if (path === null) continue;
    const url = new URL(path, remote ? root : new URL(file, root));
    assert.ok(url.href.startsWith(root.href), target);
    assert.ok(statSync(url).isFile(), target);
    if (url.hash) {
      const headings = readFileSync(url, 'utf8').matchAll(/^#+ (.+)$/gm);
      assert.ok([...headings].some(([, title]) => '#' + title.toLowerCase().replaceAll(' ', '-') === url.hash), target);
    }
  }
}

const markers = {
  en: 'experimental', ru: 'экспериментальные', es: 'experimentales',
  fr: 'expérimentales', pt: 'experimentais', zh: '实验', tr: 'deneysel',
};
const languages = Object.keys(markers).sort();
const parity = obj => assert.deepEqual(Object.keys(obj).sort(), languages);
assert.deepEqual([...ORDER].sort(), languages);
const active = read('frontend/src/locales/additions.ts').match(/export const LANGS = (\[.*?\]) as const/);
assert.deepEqual(JSON.parse(active[1]).sort(), languages);
parity(STRINGS);
const pack = json('frontend/src/locales/additions/fk067.json');
parity(pack);
const news = json('frontend/src/data/news.json');
assert.equal(new Set(news.map(item => item.id)).size, news.length);
const [latest, notice, ...previous] = news;
const history = [latest, ...previous];
assert.equal(notice.id, 'speech-studio-platform-guide');
assert.equal(notice.date, '');
assert.ok(!Object.hasOwn(notice, 'release'));
assert.equal(history[0].release, `${repo}/releases/tag/v${version}`);
for (const item of news) {
  parity(item.title);
  parity(item.body);
  for (const field of ['title', 'body']) {
    assert.notEqual(item[field].tr.trim(), item[field].en.trim(), `${item.id}: untranslated ${field}`);
  }
  const urls = body => Array.from(body.matchAll(/https?:\/\/[^\s)]+/g), match => match[0]).sort();
  assert.deepEqual(urls(item.body.tr), urls(item.body.en), `${item.id}: Turkish news links`);
  for (const lang of ORDER) {
    assert.ok(item.title[lang].trim() && item.body[lang].trim(), `${item.id}:${lang}`);
    for (const [link] of item.body[lang].matchAll(/https?:\/\/[^\s)]+\/releases\/[^\s)]+/g)) {
      assert.ok(link.startsWith(repo + '/releases/'), link);
    }
  }
}
for (const item of history) {
  const [, tag] = /^speech-studio-(\d+-\d+-\d+)$/.exec(item.id);
  assert.equal(item.release, `${repo}/releases/tag/v${tag.replaceAll('-', '.')}`);
  assert.match(item.date, /^\d{4}-\d{2}-\d{2}$/);
}

const files = {
  windows: `Speech.Studio_${version}_x64-setup.exe`,
  portable: `Speech-Studio-${version}-portable-windows-x64.zip`,
  macos: `Speech-Studio-${version}-macos-arm64.dmg`,
  appimage: `Speech-Studio-${version}-linux-x86_64-experimental.AppImage`,
  deb: `Speech-Studio-${version}-linux-amd64-experimental.deb`,
};
assert.deepEqual(Object.fromEntries(PACKAGES.map(p => [p.id, p.file])), files);
const readme = read('README.md');
assert.match(readme, /^## License$/m);
assert.match(readme, /^- \*\*OS:\*\* Windows 10 \/ 11 \(x64\); macOS 13 or newer on Apple silicon and Linux x86-64 as experimental builds$/m);
assert.ok(readme.includes('](docs/USER-GUIDE.md#availability)'));
const download = readme.split('\n').find(line => line.startsWith('1. **Download**'));
assert.ok(download?.includes(`[latest release](${repo}/releases/latest)`), 'README: release link');
for (const name of Object.values(files)) {
  const template = name.replace(version, '<version>');
  assert.ok(download.includes('`' + template + '`'), `README: missing package ${template}`);
}
const pageUrl = lang => STUDIO.site + (lang === 'en' ? '' : lang + '.html');
const pages = localPages();
const sitemap = pages.get('sitemap.xml');
const published = STUDIO.published;
assert.match(published.version, /^\d+\.\d+\.\d+$/);
assert.ok(Number.isSafeInteger(published.installerBytes) && published.installerBytes > 0);
assert.ok(published.files.windows);
for (const [id, name] of Object.entries(published.files)) {
  assert.equal(name, files[id].replace(version, published.version));
}
for (const lang of ORDER) {
  const { availability, platforms } = STRINGS[lang];
  parity(STRINGS[lang].langNames);
  assert.match(availability.windows, /^Windows 10\/11 x64/);
  assert.ok(!availability.windows.includes(markers[lang]));
  for (const text of [availability.experimental, notice.body[lang]]) {
    for (const term of ['macOS 13', 'Linux x86-64', markers[lang]]) {
      assert.ok(text.includes(term), `${lang}: missing ${term}`);
    }
  }
  assert.deepEqual(pack[lang].availability, { title: notice.title[lang], body: notice.body[lang] });
  const html = pages.get(lang === 'en' ? 'index.html' : lang + '.html');
  assert.ok(html.includes(`<html lang="${lang}">`));
  assert.ok(html.includes(`href="${pageUrl(lang)}" aria-current="page">${STUDIO.name}</a>`));
  assert.ok(html.includes(`rel="canonical" href="${pageUrl(lang)}"`));
  assert.ok(sitemap.includes(`<loc>${pageUrl(lang)}</loc>`));
  for (const code of [...ORDER, 'x-default']) {
    const link = `hreflang="${code}" href="${pageUrl(code === 'x-default' ? 'en' : code)}"`;
    assert.ok(html.includes(link) && sitemap.includes(link), link);
  }
  for (const id of Object.keys(files)) assert.ok(platforms[id]?.trim());
  const downloads = Object.entries(published.files).map(([id, file]) =>
    [`${repo}/releases/download/v${published.version}/${file}`, id]);
  assert.deepEqual(Array.from(html.matchAll(/href="([^"]+)" data-package="([^"]+)"/g),
    match => match.slice(1)), downloads);
  const catalog = ['en', 'tr'].includes(lang) ? 'MODELS.md' : `MODELS.${lang}.md`;
  assert.ok(statSync(new URL(catalog, root)).isFile(), catalog);
  const link = `<a href="${repo}/blob/main/${catalog}">${STRINGS[lang].modelCatalog}</a>`;
  assert.ok(STRINGS[lang].modelCatalog.trim());
  assert.ok(html.match(/<section id="faq">([\s\S]*?)<\/section>/)[1].includes(link), lang);
  assert.ok(html.match(/<footer>([\s\S]*?)<\/footer>/)[1].includes(link), lang);
  for (const [, target] of html.matchAll(/(?:href|src)="([^"]+)"/g)) {
    if (target.includes('/releases/')) {
      assert.ok(target === repo + '/releases/latest' || downloads.some(([url]) => url === target), target);
    }
    if (target.startsWith('https://')) continue;
    const url = new URL(target, new URL('docs/', root));
    assert.ok(url.href.startsWith(new URL('docs/', root).href), target);
    assert.ok(statSync(url).isFile(), target);
    if (target.startsWith('screenshots/')) assert.ok(target.startsWith(`screenshots/${lang === 'tr' ? 'en' : lang}-`), target);
  }
}
for (const [name, expected] of pages) {
  assert.ok(read('docs/' + name) === expected, `Stale docs/${name}: node scripts/build-pages.mjs --local-pages`);
}
console.log(`Speech Studio ${version}: ${ORDER.length} pages, sitemap, local links, guides and news verified`);
