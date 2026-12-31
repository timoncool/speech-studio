// Renders the project page into docs/index.html (English) and docs/<lang>.html, and
// docs/sitemap.xml. Every page is plain HTML in its own language, with the app and its
// questions described for search engines and AI answers (schema.org JSON-LD), so readers
// without JavaScript, crawlers and assistants all see the same page.
import { existsSync, openSync, readFileSync, readSync, closeSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { ORDER, STRINGS } from '../docs/site/strings.mjs';
import { ENGINES as engineNames, GROUPS, STRESS, voiceName } from '../docs/site/samples.mjs';
import { STUDIO } from '../docs/site/studio.mjs';
import { ASR_BENCH, ENGINE_BENCH, LIVE_BENCH } from '../docs/site/engines.mjs';
// the studio's version, from the one place it is written
const VERSION = JSON.parse(readFileSync(new URL('../desktop/src-tauri/tauri.conf.json', import.meta.url), 'utf8')).version;
function packagesFor(version) {
  return [
    { id: 'windows', file: `Speech.Studio_${version}_x64-setup.exe` },
    { id: 'portable', file: `Speech-Studio-${version}-portable-windows-x64.zip` },
    { id: 'macos', file: `Speech-Studio-${version}-macos-arm64.dmg` },
    { id: 'appimage', file: `Speech-Studio-${version}-linux-x86_64-experimental.AppImage` },
    { id: 'deb', file: `Speech-Studio-${version}-linux-amd64-experimental.deb` },
  ];
}
export const PACKAGES = packagesFor(VERSION);

function releaseDownloads(release, repo) {
  const { tag_name: tag, assets } = release;
  if (release.draft || release.prerelease || typeof tag !== 'string' ||
      !/^v\d+\.\d+\.\d+$/.test(tag) || release.html_url !== `${repo}/releases/tag/${tag}` ||
      !Array.isArray(assets)) throw new Error('Invalid public release');
  const downloads = [];
  for (const { id, file } of packagesFor(tag.slice(1))) {
    const href = `${repo}/releases/download/${tag}/${file}`;
    const asset = assets.find(item => item?.name === file && item.browser_download_url === href &&
      (item.state === undefined || item.state === 'uploaded') && Number.isSafeInteger(item.size) && item.size > 0);
    if (asset) downloads.push({ id, href, size: asset.size });
  }
  return downloads;
}

function releaseLabel(tag, bytes, lang) {
  if (!bytes) return tag;
  const size = (bytes / 1_000_000).toLocaleString(lang, { maximumFractionDigits: 2 });
  return `${tag} · ${size} MB`;
}

const docs = join(dirname(fileURLToPath(import.meta.url)), '..', 'docs');
const css = readFileSync(join(docs, 'site', 'page.css'), 'utf8');
const { name: NAME, repo: REPO, site: SITE } = STUDIO;
const published = STUDIO.published;
const publicTag = `v${published.version}`;

// The author's voice studios as tabs over the page: the same language on each site.
const FAMILY = [
  ['art', 'Art Studio', 'https://timoncool.github.io/art-studio/'],
  ['speech', 'Speech Studio', 'https://timoncool.github.io/speech-studio/'],
  ['dub', 'Dub Studio', 'https://timoncool.github.io/dub-studio/'],
  ['yue2', 'Ultimate Music Studio', 'https://timoncool.github.io/YuE2-Studio/'],
];
function studioPath(id, lang) {
  if (id === STUDIO.id) return lang === 'en' ? '' : file(lang);
  const common = ['en', 'ru', 'zh', 'es', 'pt', 'fr'];
  if (id === 'dub') return '?lang=' + (common.includes(lang) ? lang : 'en');
  const supported = id === 'yue2' ? ['en', 'ru', 'zh', 'ja', 'ko', 'pt', 'hu'] : common;
  return lang !== 'en' && supported.includes(lang) ? file(lang) : '';
}

const escape = (text) => String(text)
  .replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
const file = (lang) => (lang === 'en' ? 'index.html' : `${lang}.html`);
const pageUrl = (lang) => `${SITE}${lang === 'en' ? '' : file(lang)}`;
const shot = (lang, name) => `screenshots/${published.imageLanguages[lang]}-${name}.webp`;
/** A screenshot's width and height, from its WebP header (lossy VP8, lossless VP8L or extended VP8X). */
function pictureSize(lang, name) {
  const handle = openSync(join(docs, shot(lang, name)), 'r');
  const head = Buffer.alloc(30);
  readSync(handle, head, 0, 30, 0);
  closeSync(handle);
  const chunk = head.toString('ascii', 12, 16);
  if (chunk === 'VP8X') return [1 + head.readUIntLE(24, 3), 1 + head.readUIntLE(27, 3)];
  if (chunk === 'VP8L') {
    const bits = head.readUInt32LE(21);
    return [(bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1];
  }
  if (chunk === 'VP8 ') return [head.readUInt16LE(26) & 0x3fff, head.readUInt16LE(28) & 0x3fff];
  throw new Error(`[ERROR] ${shot(lang, name)} is not a WebP picture`);
}
const starsBadge = (alt) => `<img class="stars" src="https://img.shields.io/github/stars/${REPO.replace('https://github.com/', '')}?style=flat&amp;label=%E2%98%85&amp;color=3f3f46" alt="${alt}" height="20" />`;

/** The first sentence of a text: the one line a tile or the hero has room for. */
function firstSentence(text) {
  const cjk = text.match(/^(.+?[。！？])/);
  const latin = text.match(/^(.+?[.!?])(\s|$)/);
  const cut = [cjk?.[1], latin?.[1]].filter(Boolean).sort((a, b) => a.length - b.length)[0];
  return cut ?? text;
}

function page(lang) {
  const preview = `og-${published.imageLanguages[lang]}.jpg`;
  if (!existsSync(join(docs, preview))) throw new Error(`Missing preview: ${preview}`);
  const ENGINES = lang === 'tr' ? { ...engineNames, 'qwen3-tts-ru': 'Qwen3-TTS + Rusça vurgu LoRA’sı' } : engineNames;
  const { windows, experimental, models } = STRINGS[lang].availability;
  const ctaNote = lang === 'zh' ? `${windows}；${experimental}${models}`
    : `${windows}${lang === 'fr' ? ' ; ' : '; '}${experimental} ${models}`;
  const s = STRINGS[lang];
  for (const key of Object.keys(STRINGS.en)) {
    if (!(key in s)) throw new Error(`[ERROR] ${lang} is missing "${key}"`);
  }
  const shotAlt = (name) => {
    const found = s.shots.find(([id]) => id === name);
    if (!found) throw new Error(`[ERROR] no screenshot ${name} in ${lang}`);
    return found[1];
  };

  const alternates = [
    ...ORDER.map((code) => `<link rel="alternate" hreflang="${code}" href="${pageUrl(code)}" />`),
    `<link rel="alternate" hreflang="x-default" href="${pageUrl('en')}" />`,
  ].join('\n');
  const family = FAMILY
    .map(([id, label, url]) => `    <a href="${url}${studioPath(id, lang)}"${id === STUDIO.id ? ' aria-current="page"' : ''}>${label}</a>`)
    .join('\n');
  const nav = ORDER
    .map((code) => `      <a href="${file(code)}" hreflang="${code}"${code === lang ? ' aria-current="page"' : ''}>${escape(STRINGS[code].label)}</a>`)
    .join('\n');

  const download = `<a class="btn primary" href="${REPO}/releases/latest">${escape(s.ctaDownload)}<small data-release>${releaseLabel(publicTag, published.installerBytes, lang)}</small></a>`;
  const platforms = `<p class="platforms">${Object.entries(published.files).map(([id, name]) =>
    `<a href="${REPO}/releases/download/${publicTag}/${name}" data-package="${id}">${escape(s.platforms[id])}</a>`).join(' · ')}</p>`;

  const tiles = STUDIO.bento.map(({ feature, shot: name }) => {
    const [title, body] = s.features[feature];
    const [width, height] = pictureSize(lang, name);
    return `      <article class="tile">
        <h3>${escape(title)}</h3>
        <figure class="shot"><img src="${shot(lang, name)}" alt="${escape(shotAlt(name))}" loading="lazy" width="${width}" height="${height}" /></figure>
        <p>${escape(firstSentence(body))}</p>
      </article>`;
  }).join('\n');

  // Examples: the page's own language first, the Russian stress pairs next, the other languages folded.
  const clipCard = (clip, extra = '') => `      <figure class="sample${extra}"><figcaption><b>${escape(ENGINES[clip.engine])}</b><span>${escape(voiceName(clip.voice, lang))}<span class="kind">${escape(clip.kind === 'clone' ? s.clone : s.preset)}</span></span></figcaption><audio controls preload="none" src="samples/${clip.file}"></audio></figure>`;
  // a language's name heads its first text only
  const group = (g, at, all) => `    <div class="lang-group" lang="${g.lang}">
${at > 0 && all[at - 1].lang === g.lang ? '' : `      <h3>${escape(s.langNames[g.lang])}</h3>\n`}
      <blockquote>${escape(g.text)}</blockquote>
${g.rows.map((row) => `      <div class="samples">
${row.clips.map((clip) => clipCard(clip)).join('\n')}
      </div>`).join('\n')}
${g.note ? `      <p class="sample-note">${escape(s[g.note])}</p>\n` : ''}    </div>`;
  const own = GROUPS.filter((g) => g.lang === lang);
  const others = GROUPS.filter((g) => g.lang !== lang);
  const stress = `  <section id="stress">
    <h2>${escape(s.stressTitle)}</h2>
    <p class="sub">${escape(s.stressSub)}</p>
${STRESS.map((item) => `    <div class="lang-group" lang="ru">
      <blockquote>${escape(item.text)}</blockquote>
${item.pairs.map((pair) => `      <div class="pair">
${clipCard({ ...pair, file: pair.before }, ' before').replace(`<b>${escape(ENGINES[pair.engine])}</b>`, `<b>${escape(ENGINES[pair.engine])} · ${escape(s.before)}</b>`)}
${clipCard({ ...pair, file: pair.after }, ' after').replace(`<b>${escape(ENGINES[pair.engine])}</b>`, `<b>${escape(ENGINES[pair.engine])} · ${escape(s.after)}</b>`)}
      </div>`).join('\n')}
    </div>`).join('\n')}
  </section>
`;
  const samples = `  <section id="listen">
    <h2>${escape(s.samplesTitle)}</h2>
    <p class="sub">${escape(s.samplesSub)}</p>
${own.map((g, at, all) => group(g, at, all)).join('\n')}
${!own.length ? others.map(group).join('\n') : lang === 'ru' ? '' : `    <details class="more"><summary>${escape(s.samplesMore)} (${others.length})</summary>
${others.map((g, at, all) => group(g, at, all)).join('\n')}
    </details>
`}    <p class="disclaimer">${escape(s.disclaimer)}</p>
  </section>
`;
  // the Russian page leads with its own stress pairs; the others show them after their own examples
  const listen = lang === 'ru' ? `${stress}${samples}` : `${samples}${stress}`;

  const u = s.engineUnits;
  const number = (value) => value.toLocaleString(lang, { minimumFractionDigits: value < 10 ? 1 : 0, maximumFractionDigits: 1 });
  const first = (ms) => (ms == null ? '—' : ms < 1000 ? `${number(ms)} ${u.ms}` : `${number(ms / 1000)} ${u.s}`);
  const gb = (value, approx) => (value == null ? '—' : `${approx ? '~' : ''}${number(value)} ${u.gb}`);
  const times = (value) => (value == null ? '—' : `${number(value)}${u.x}`);
  const engines = `  <section id="engines">
    <h2>${escape(s.enginesTitle)}</h2>
    <p class="sub">${escape(s.enginesSub)}</p>
    <div class="scroll"><table>
      <thead><tr>${s.engineCols.map((col) => `<th>${escape(col)}</th>`).join('')}</tr></thead>
      <tbody>
${ENGINE_BENCH.map((row) => `        <tr><td><b>${escape(ENGINES[row.engine])}</b></td><td>${escape(s.engineRoles[row.engine])}</td><td>${times(row.speed)}</td><td>${first(row.firstMs)}</td><td>${escape(u[row.stream])}</td><td>${gb(row.diskGB)}</td><td>${gb(row.vramGB, row.vramApprox)}</td></tr>`).join('\n')}
      </tbody>
    </table></div>
    <h3>${escape(s.asrTitle)}</h3>
    <p class="sub">${escape(s.asrSub)}</p>
    <div class="scroll"><table>
      <thead><tr>${s.asrCols.map((col) => `<th>${escape(col)}</th>`).join('')}</tr></thead>
      <tbody>
${ASR_BENCH.map((row) => `        <tr><td><b>${escape(row.name)}</b></td><td>${escape(s.asrRoles[row.model])}</td><td>${times(row.gpu)}</td><td>${times(row.cpu)}</td><td>${row.langs}</td><td>${gb(row.diskGB)}</td><td>${gb(row.vramGB)}</td></tr>`).join('\n')}
      </tbody>
    </table></div>
    <h3>${escape(s.liveTitle)}</h3>
    <p class="sub">${escape(s.liveSub)}</p>
    <div class="scroll"><table>
      <tbody>
${LIVE_BENCH.map((row) => `        <tr><td>${escape(s.liveSteps[row.step])}</td><td><b>${row.ms.map(first).join(' – ')}</b></td></tr>`).join('\n')}
      </tbody>
    </table></div>
  </section>
`;

  const shown = new Set([STUDIO.hero, ...STUDIO.bento.map(({ shot: name }) => name)]);
  const capital = (text) => text.charAt(0).toLocaleUpperCase(lang) + text.slice(1);
  const steps = s.steps
    .map(([title, body], index) => `      <li><b><span class="num">${index + 1}</span>${escape(title)}</b><span>${escape(capital(body))}</span></li>`)
    .join('\n');

  // Questions and answers: shown as they are, and handed to search engines and AI answers as FAQPage.
  const catalog = lang === 'en' || lang === 'tr' ? 'MODELS.md' : `MODELS.${lang}.md`;
  const license = `<p>${escape(s.footerLicense)} <a href="${REPO}/blob/main/${catalog}">${escape(s.modelCatalog)}</a></p>`;
  const faq = [
    { q: s.qGpu, text: [s.gpuAnswer], html: `<p>${escape(s.gpuAnswer)}</p>` },
    { q: s.qFree, text: [s.aFree], html: `<p>${escape(s.aFree)}</p>` },
    { q: s.qOffline, text: [s.privacySub, ...s.privacy.map(([t, b]) => `${t}: ${b}`)], html: `<p>${escape(s.privacySub)}</p><ul>${s.privacy.map(([t, b]) => `<li><b>${escape(t)}</b> — ${escape(b)}</li>`).join('')}</ul>` },
    { q: s.qStress, text: [s.features[STUDIO.faq.stress][1], s.stressSub], html: `<p>${escape(s.features[STUDIO.faq.stress][1])}</p><p>${escape(s.stressSub)}</p>` },
    { q: s.qLicense, text: [s.footerLicense, s.modelCatalog], html: license },
    { q: s.qAgent, text: [s.features[STUDIO.faq.mcp][1]], html: `<p>${escape(s.features[STUDIO.faq.mcp][1])}</p><pre>claude mcp add --transport http speech-studio http://127.0.0.1:8797/mcp</pre>` },
    { q: s.qBuilt, text: [s.archSub], html: `<p>${escape(s.archSub)}</p><pre>${escape(STUDIO.arch)}</pre>` },
  ];

  const author = { '@type': 'Person', '@id': 'https://github.com/timoncool#person', name: 'Nerual Dreming', url: 'https://github.com/timoncool',
    sameAs: ['https://github.com/timoncool', 'https://t.me/nerual_dreming', 'https://x.com/nerualdreming', 'https://artgeneration.me'] };
  const ld = {
    '@context': 'https://schema.org',
    '@graph': [
      {
        '@type': 'SoftwareApplication', '@id': `${SITE}#app`, name: NAME, url: pageUrl(lang), inLanguage: lang,
        description: s.description, applicationCategory: 'MultimediaApplication', applicationSubCategory: 'Text to speech and speech recognition',
        operatingSystem: 'Windows 10, Windows 11, macOS 13, Linux', softwareVersion: published.version, fileSize: `${published.installerBytes} bytes`,
        downloadUrl: `${REPO}/releases/latest`, isAccessibleForFree: true, license: 'https://opensource.org/licenses/MIT',
        offers: { '@type': 'Offer', price: '0', priceCurrency: 'USD' },
        image: `${SITE}${preview}`, screenshot: `${SITE}${shot(lang, STUDIO.hero)}`,
        codeRepository: REPO, sameAs: [REPO], author: { '@id': author['@id'] }, dateModified: STUDIO.updated,
      },
      author,
      { '@type': 'FAQPage', inLanguage: lang, mainEntity: faq.map(({ q, text }) => ({ '@type': 'Question', name: q, acceptedAnswer: { '@type': 'Answer', text: text.join(' ') } })) },
    ],
  };

  return `<!doctype html>
<html lang="${lang}">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>${escape(s.title)}</title>
<meta name="description" content="${escape(s.description)}" />
<link rel="canonical" href="${pageUrl(lang)}" />
${alternates}
<link rel="icon" type="image/svg+xml" href="favicon.svg" />
<meta property="og:type" content="website" />
<meta property="og:site_name" content="${NAME}" />
<meta property="og:title" content="${escape(s.title)}" />
<meta property="og:description" content="${escape(s.description)}" />
<meta property="og:url" content="${pageUrl(lang)}" />
<meta property="og:locale" content="${lang}" />
<meta property="og:image" content="${SITE}${preview}" />
<meta property="og:image:width" content="1200" />
<meta property="og:image:height" content="630" />
<meta property="og:image:alt" content="${escape(s.heroTitle)}" />
<meta name="twitter:card" content="summary_large_image" />
<meta name="twitter:image" content="${SITE}${preview}" />
<link rel="preload" as="image" href="${shot(lang, STUDIO.hero)}" fetchpriority="high" />
<script type="application/ld+json">${JSON.stringify(ld).replace(/</g, '\\u003c')}</script>
<style>
${css.trimEnd()}
</style>
</head>
<body>
<header>
  <div class="utility"><div class="wrap utility-bar">
    <nav class="family" aria-label="${escape(s.navStudios)}">
${family}
    </nav>
    <nav class="langs" aria-label="${escape(s.navLanguage)}">
${nav}
    </nav>
  </div></div>
  <div class="wrap bar">
    <img class="mark" src="favicon.svg" alt="" width="30" height="30" />
    <div class="name">${NAME}</div>
    <a class="head-github" href="${REPO}">GitHub${starsBadge(escape(s.stars))}</a>
    <a class="head-download" href="${REPO}/releases/latest">${escape(s.download)}</a>
  </div>
</header>

<main class="wrap">
  <section class="hero">
    <h1>${escape(s.heroTitle)}</h1>
    <p class="lead">${escape(firstSentence(s.heroLead))}</p>
    <div class="cta">
      ${download}
      <a class="btn" href="${REPO}">${escape(s.starCta)}${starsBadge(escape(s.stars))}</a>
    </div>
    ${platforms}
    <p class="note">${escape(ctaNote)}</p>
    <figure class="hero-shot"><img src="${shot(lang, STUDIO.hero)}" alt="${escape(shotAlt(STUDIO.hero))}" width="${pictureSize(lang, STUDIO.hero)[0]}" height="${pictureSize(lang, STUDIO.hero)[1]}" fetchpriority="high" />${lang === 'tr' ? `<figcaption>${escape(s.heroCaption)}</figcaption>` : ''}</figure>
  </section>

${listen}${engines}  <section id="features">
    <h2>${escape(s.featuresTitle)}</h2>
    <div class="bento">
${tiles}
    </div>
  </section>

  <section id="screenshots">
    <h2>${escape(s.shotsTitle)}</h2>
    <p class="sub">${escape(s.shotsSub)}</p>
    <div class="gallery">
${s.shots.filter(([name]) => !shown.has(name)).map(([name, caption]) => {
    const [width, height] = pictureSize(lang, name);
    return `      <figure><img src="${shot(lang, name)}" alt="${escape(caption)}" loading="lazy" width="${width}" height="${height}" /><figcaption>${escape(caption)}</figcaption></figure>`;
  }).join('\n')}
    </div>
  </section>

  <section id="start">
    <h2>${escape(s.startTitle)}</h2>
    <ol class="steps">
${steps}
    </ol>
    <div class="cta">${download}</div>
  </section>

  <section id="faq">
    <h2>${escape(s.faqTitle)}</h2>
${faq.map(({ q, html }) => `    <details><summary>${escape(q)}</summary><div class="answer">${html}</div></details>`).join('\n')}
  </section>

  <section id="author">
    <h2>${escape(s.authorTitle)}</h2>
    <p class="sub">${escape(s.authorSub)}</p>
    <div class="pills">
      <a class="pill" href="https://github.com/timoncool">GitHub · @timoncool</a>
      <a class="pill" href="https://t.me/nerual_dreming">Telegram · @nerual_dreming</a>
      <a class="pill" href="https://x.com/nerualdreming">X · @nerualdreming</a>
      <a class="pill" href="https://t.me/neuroport">Telegram · @neuroport</a>
      <a class="pill" href="https://artgeneration.me">ArtGeneration.me</a>
      <a class="pill" href="donate.html?lang=${lang}">${escape(s.ctaDonate)}</a>
    </div>
  </section>

  <footer>
    ${license}
    <p><a href="${REPO}/blob/main/CHANGELOG.md">${escape(s.footerChanges)}</a> · <a href="${REPO}/issues">${escape(s.footerIssues)}</a> · ${escape(s.updated)} <time datetime="${STUDIO.updated}">${STUDIO.updated}</time></p>
  </footer>
</main>

<div class="viewer" id="viewer" aria-hidden="true">
  <button type="button" aria-label="${escape(s.close)}">×</button>
  <img id="viewer-image" alt="" />
</div>
<script>
const viewer = document.getElementById('viewer');
const viewerImage = document.getElementById('viewer-image');
const closeViewer = () => { viewer.classList.remove('open'); viewer.setAttribute('aria-hidden', 'true'); };
document.addEventListener('click', (event) => {
  const image = event.target.closest('.hero-shot img, .tile img, .gallery img');
  if (image) {
    viewerImage.src = image.src;
    viewerImage.alt = image.alt;
    viewer.classList.add('open');
    viewer.setAttribute('aria-hidden', 'false');
    return;
  }
  if (event.target.closest('#viewer')) closeViewer();
});
document.addEventListener('keydown', (event) => { if (event.key === 'Escape') closeViewer(); });
// one example plays at a time
document.addEventListener('play', (event) => {
  document.querySelectorAll('audio').forEach((audio) => { if (audio !== event.target) audio.pause(); });
}, true);
// the download buttons name the latest release as GitHub has it, so a new release needs no new page
fetch('https://api.github.com/repos/${REPO.replace('https://github.com/', '')}/releases/latest')
  .then((response) => (response.ok ? response.json() : Promise.reject(new Error('GitHub answered ' + response.status))))
  .then((release) => {
    ${packagesFor}
    ${releaseDownloads}
    ${releaseLabel}
    const downloads = releaseDownloads(release, '${REPO}');
    const names = ${JSON.stringify(s.platforms)};
    const links = [];
    for (const { id, href } of downloads) {
      const link = document.createElement('a');
      link.dataset.package = id;
      link.href = href;
      link.textContent = names[id];
      if (links.length) links.push(' · ');
      links.push(link);
    }
    document.querySelector('.platforms').replaceChildren(...links);
    const installer = downloads.find(item => item.id === 'windows');
    const label = releaseLabel(release.tag_name, installer?.size, '${lang}');
    document.querySelectorAll('[data-release]').forEach(element => {
      if (!installer) element.parentElement.firstChild.textContent = ${JSON.stringify(s.download)};
      element.textContent = label;
    });
  })
  .catch((error) => console.warn('Latest release not read; the page shows the one it was built with:', error));
</script>
</body>
</html>
`;
}

// The donation content picks its own language (?lang=, the reader's choice, the browser), so one page serves all.
function donatePage(sharedDonatePage) {
  const family = FAMILY
    .map(([id, label, url]) => `    <a href="${url}"${id === STUDIO.id ? ' aria-current="page"' : ''}>${label}</a>`)
    .join('\n');
  return sharedDonatePage({
    app: STUDIO.id,
    title: `Support the work · ${NAME}`,
    canonical: `${SITE}donate.html`,
    icon: '<link rel="icon" type="image/svg+xml" href="favicon.svg" />',
    siteCss: css,
    tokens: '--bg2:var(--bg);--surface:var(--panel);--surface2:var(--panel-2);--line2:rgba(255,255,255,.14);--ink:var(--text);--body:#c4c4cc;--mut:var(--muted);--faint:#6b6b75;--accent-ink:var(--accent);--on-accent:#041019;--accent-soft:rgba(76,194,255,.12);--accent-line:rgba(76,194,255,.34);',
    header: (lang) => `<header>
  <div class="utility"><div class="wrap utility-bar">
    <nav class="family" aria-label="Studios">
${family}
    </nav>
    <div class="donate-lang">
${lang}
    </div>
  </div></div>
  <div class="wrap bar">
    <img class="mark" src="favicon.svg" alt="" width="30" height="30" />
    <div class="name">${NAME}</div>
    <a class="head-github" href="${REPO}">GitHub${starsBadge('GitHub stars')}</a>
  </div>
</header>`,
  });
}

// The sitemap names every language of the page and ties them together, as the pages do.
const links = [...ORDER.map((code) => `    <xhtml:link rel="alternate" hreflang="${code}" href="${pageUrl(code)}"/>`),
  `    <xhtml:link rel="alternate" hreflang="x-default" href="${pageUrl('en')}"/>`].join('\n');
const sitemap = `<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">
${ORDER.map((code) => `  <url>
    <loc>${pageUrl(code)}</loc>
    <lastmod>${STUDIO.updated}</lastmod>
${links}
  </url>`).join('\n')}
</urlset>
`;
export function localPages() {
  const outputs = new Map();
  for (const lang of ORDER) {
    if (!/^(en|ru|es|fr|pt|zh|tr)$/.test(lang)) throw new Error(`Unapproved page: ${lang}`);
    const html = page(lang);
    for (const [, asset] of html.matchAll(/src="(samples\/[^"]+)"/g)) {
      if (!existsSync(join(docs, asset))) throw new Error(`Missing sample: ${asset}`);
    }
    outputs.set(file(lang), html.replaceAll('\r\n', '\n'));
  }
  outputs.set('sitemap.xml', sitemap);
  return outputs;
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  const local = process.argv.includes('--local-pages');
  let donateModule, donate;
  if (!local) {
    donateModule = join(process.env.STUDIO_HUB_DIR || join(docs, '..', '..', 'studio-hub'), 'site', 'donate', 'donate.mjs');
    if (!existsSync(donateModule)) throw new Error(`[ERROR] ${donateModule} not found: set STUDIO_HUB_DIR to the studio-hub checkout`);
    donate = await import(pathToFileURL(donateModule).href);
  }
  for (const [name, contents] of localPages()) {
    writeFileSync(join(docs, name), contents, 'utf8');
    console.log(`[OK] docs/${name}`);
  }
  if (!local) {
    writeFileSync(join(docs, 'donate.html'), donatePage(donate.donatePage), 'utf8');
    console.log(`[OK] docs/donate.html, docs/donate-img (${donate.syncDonateImages(docs).length} pictures)`);
    const { writeGithubDonate, readmesOf } = await import(pathToFileURL(join(dirname(donateModule), 'github.mjs')).href);
    const github = writeGithubDonate(join(docs, '..'), { donatePage: `${SITE}donate.html`, readmes: readmesOf(join(docs, '..')) });
    console.log(`[OK] .github/FUNDING.yml, DONATE (${github.langs.join(', ')}), README donation widget`);
  }
}
