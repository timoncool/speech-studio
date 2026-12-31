import assert from 'node:assert/strict';
import { statSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { localPages } from './build-pages.mjs';
import { STRINGS } from '../docs/site/strings.mjs';

const repo = 'https://github.com/timoncool/speech-studio';
const pages = localPages();
const confirmed = [
  'Speech.Studio_0.6.0_x64-setup.exe',
  'Speech-Studio-0.6.0-portable-windows-x64.zip',
  'Speech-Studio-0.6.0-linux-x86_64-experimental.AppImage',
  'Speech-Studio-0.6.0-linux-amd64-experimental.deb',
];

for (const lang of ['en', 'ru', 'es', 'fr', 'pt', 'zh', 'tr']) {
  test(lang + ': static downloads and model licensing', () => {
    const html = pages.get(lang === 'en' ? 'index.html' : lang + '.html');
    const links = Array.from(html.matchAll(/href="([^"]+\/releases\/[^"]+)"/g), match => match[1]);
    assert.deepEqual(links.filter(url => url !== repo + '/releases/latest'),
      confirmed.map(name => repo + '/releases/download/v0.6.0/' + name));
    assert.equal(links.filter(url => url === repo + '/releases/latest').length, 3);
    assert.doesNotMatch(html, /releases\/latest\/download/);
    assert.equal(html.match(/<small data-release>v0\.6\.0 · 23[.,]11 MB<\/small>/g)?.length, 2);
    const graph = JSON.parse(html.match(/<script type="application\/ld\+json">(.+?)<\/script>/)[1])['@graph'];
    const app = graph.find(item => item['@type'] === 'SoftwareApplication');
    const site = 'https://timoncool.github.io/speech-studio/';
    const imageLang = lang === 'tr' ? 'en' : lang;
    const preview = `og-${imageLang}.jpg`;
    const hero = `screenshots/${imageLang}-01-speech.webp`;
    assert.ok(html.includes(`<html lang="${lang}">`));
    assert.equal(app.inLanguage, lang);
    assert.equal(app.image, site + preview);
    assert.equal(app.screenshot, site + hero);
    assert.ok(html.includes(`rel="preload" as="image" href="${hero}"`));
    assert.ok(html.includes(`property="og:image" content="${app.image}"`));
    assert.ok(html.includes(`name="twitter:image" content="${app.image}"`));
    const images = Array.from(html.matchAll(/screenshots\/[^"]+\.webp|og-[a-z]+\.jpg/g), match => match[0]);
    assert.equal(images.length, 17);
    for (const path of images) {
      assert.ok(path === preview || path.startsWith(`screenshots/${imageLang}-`), path);
      const image = statSync(new URL('../docs/' + path, import.meta.url));
      assert.ok(image.isFile() && image.size > 0, path);
    }
    for (const [name, caption] of STRINGS[lang].shots) {
      const path = `screenshots/${imageLang}-${name}.webp`;
      assert.ok(html.includes(`src="${path}" alt="${caption}"`), path);
    }
    if (lang === 'tr') {
      const heroFigure = html.match(/<figure class="hero-shot">([\s\S]*?)<\/figure>/)[1];
      const galleryIntro = html.match(/<section id="screenshots">([\s\S]*?)<div class="gallery">/)[1];
      assert.ok(heroFigure.includes(`src="${hero}"`));
      assert.ok(heroFigure.includes('<figcaption>İngilizce arayüz</figcaption>'));
      assert.ok(galleryIntro.includes('<p class="sub">Ekran görüntülerinde İngilizce arayüz gösterilmektedir.</p>'));
      assert.doesNotMatch(heroFigure + galleryIntro, /\d+\.\d+\.\d+/);
    }
    assert.equal(app.softwareVersion, '0.6.0');
    assert.equal(app.fileSize, '23111916 bytes');
    assert.equal(app.dateModified, '2026-12-31');
    const answers = graph.find(item => item['@type'] === 'FAQPage').mainEntity;
    const answer = answers.find(item => item.name === STRINGS[lang].qLicense).acceptedAnswer.text;
    const file = { en: 'MODELS.md', tr: 'MODELS.md', ru: 'MODELS.ru.md' }[lang] || 'MODELS.' + lang + '.md';
    const label = STRINGS[lang].modelCatalog;
    if (lang === 'tr') assert.match(label, /İngilizce/);
    if (lang === 'ru') assert.match(label, /Каталог моделей/);
    const link = '<a href="' + repo + '/blob/main/' + file + '">' + label + '</a>';
    const faq = html.match(/<section id="faq">([\s\S]*?)<\/section>/)[1];
    const footer = html.match(/<footer>([\s\S]*?)<\/footer>/)[1];
    for (const section of [faq, footer]) {
      assert.ok(section.includes(link));
      assert.doesNotMatch(section, /README|#license|transcribe\.cpp|Python/);
    }
    const paragraph = faq.split('<summary>' + STRINGS[lang].qLicense + '</summary>')[1].match(/<p>(.*?)<\/p>/)[1];
    assert.equal(paragraph.replace(/<[^>]+>/g, ''), answer);
    assert.match(answer, /MIT/);
  });
}

const latest = {
  tag_name: 'v0.7.0',
  html_url: repo + '/releases/tag/v0.7.0',
  draft: false,
  prerelease: false,
};
function asset(name) {
  return { name, browser_download_url: repo + '/releases/download/v0.7.0/' + name, size: 25000000, state: 'uploaded' };
}
const installer = asset('Speech.Studio_0.7.0_x64-setup.exe');
const portable = asset('Speech-Studio-0.7.0-portable-windows-x64.zip');
const mac = asset('Speech-Studio-0.7.0-macos-arm64.dmg');

async function renderLatest(release) {
  const script = pages.get('index.html').match(/<script>([\s\S]*?)<\/script>/)[1];
  const result = { warnings: [], links: null };
  const label = { parentElement: { firstChild: { textContent: 'Download for Windows' } } };
  const platforms = { replaceChildren(...nodes) { result.links = nodes.filter(node => typeof node !== 'string'); } };
  await runInNewContext(script, {
    document: {
      getElementById() {},
      addEventListener() {},
      createElement: () => ({ dataset: {} }),
      querySelector: selector => selector === '.platforms' && platforms,
      querySelectorAll: selector => selector === '[data-release]' && [label],
    },
    fetch: async () => ({ ok: !!release, status: release ? 200 : 503, json: async () => release }),
    console: { warn: (...args) => result.warnings.push(args) },
  });
  return { ...result, label: label.textContent, cta: label.parentElement.firstChild.textContent };
}

test('published assets replace static links, with and without macOS', async () => {
  for (const assets of [[installer, portable], [installer, portable, mac]]) {
    const result = await renderLatest({ ...latest, assets });
    assert.deepEqual(result.warnings, []);
    assert.equal(result.label, 'v0.7.0 · 25 MB');
    assert.deepEqual(result.links.map(link => link.href), assets.map(item => item.browser_download_url));
    if (assets.includes(mac)) assert.equal(result.links.at(-1).textContent, STRINGS.en.platforms.macos);
  }
});

test('missing installer, foreign URLs and misleading names never become downloads', async () => {
  const result = await renderLatest({ ...latest, assets: [
    portable, asset(installer.name + '.sig'), asset('latest.json'), asset('other-setup.exe'),
    asset('Speech-Studio-0.7.0-macos-x64.dmg'), asset('other.deb'), asset('other.AppImage'),
    { ...installer, browser_download_url: portable.browser_download_url },
    { ...installer, browser_download_url: installer.browser_download_url.replace('https:', 'http:') },
    { ...mac, browser_download_url: mac.browser_download_url.replace('timoncool', 'other') },
    { ...mac, browser_download_url: mac.browser_download_url.replace('v0.7.0', 'v0.6.0') },
  ] });
  assert.deepEqual(result.links.map(link => link.dataset.package), ['portable']);
  assert.equal(result.label, 'v0.7.0');
  assert.equal(result.cta, 'Download');
});

test('API failures and invalid releases leave static downloads untouched', async () => {
  for (const change of [null, { draft: true }, { prerelease: true }, { tag_name: 'v0.8.0' },
    { tag_name: 'v0.7.0-beta', html_url: latest.html_url + '-beta' },
    { html_url: latest.html_url.replace('github.com', 'example.org') }]) {
    const result = await renderLatest(change && { ...latest, assets: [installer], ...change });
    assert.equal(result.warnings.length, 1);
    assert.equal(result.links, null);
    assert.equal(result.label, undefined);
  }
});
