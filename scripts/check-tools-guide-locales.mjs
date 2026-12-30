import { readFileSync } from 'node:fs';
import { dirname, isAbsolute, posix, relative, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { ORDER } from '../docs/site/strings.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const uriPrefix = 'studio://guide/';
const links = (text) => [...text.matchAll(/(?<!!)\[([^\]]+)\]\(([^)]+)\)/g)];
const actions = (text) => [...text.matchAll(/`([^`]+)`/g)].map((match) => match[1]);
const normalize = (uri, lang) => uri.replace(new RegExp(`-(?:${lang})(?=$|#)`), '-{lang}');

function read(rootDir, file) {
  const path = resolve(rootDir, file);
  const fromRoot = relative(rootDir, path);
  if (isAbsolute(fromRoot) || fromRoot === '..' || fromRoot.startsWith(`..${sep}`)) {
    throw new Error(`${file}: path outside repository`);
  }
  try {
    return readFileSync(path, 'utf8');
  } catch (error) {
    throw new Error(`${file}: ${error.message}`);
  }
}

export function load(rootDir = root) {
  const source = read(rootDir, 'crates/speech-server/src/app/tools/guides.rs');
  const section = source.match(/pub\(crate\) const TOPICS:[\s\S]*?=\s*&\[([\s\S]*?)\n\];/);
  if (!section) throw new Error('guides.rs: TOPICS not found');
  const topics = [...section[1].matchAll(/\(\s*"([^"]+)"\s*,/g)].map((match) => match[1]);
  const pages = {};
  for (const match of source.matchAll(/"([^"]+)"\s*=>\s*include_str!\("([^"]+)"\)/g)) {
    const file = posix.normalize(posix.join('crates/speech-server/src/app/tools', match[2]));
    pages[match[1]] = { file, text: read(rootDir, file) };
  }
  const indexes = Object.fromEntries(ORDER.map((lang) => {
    const file = `docs/tools/INDEX-${lang}.md`;
    return [lang, { file, text: read(rootDir, file) }];
  }));
  for (const lang of ORDER) read(rootDir, `frontend/src/locales/${lang}.json`);
  return { languages: ORDER, topics, indexes, pages, read: (file) => read(rootDir, file) };
}

function slug(text) {
  return text.toLowerCase().replace(/<[^>]*>/g, '').replace(/[^\p{L}\p{N}_ -]/gu, '').trim().replace(/ /g, '-');
}

function anchors(text) {
  const seen = new Map();
  return new Set([...text.matchAll(/^#{1,6}\s+(.+?)\s*#*\s*$/gm)].map((match) => {
    const base = slug(match[1]);
    const n = seen.get(base) || 0;
    seen.set(base, n + 1);
    return n ? `${base}-${n}` : base;
  }));
}

export function validate(data) {
  const errors = [];
  const fail = (file, lang, message) => errors.push(`${file} [${lang}]: ${message}`);
  const topics = new Set(data.topics);
  if (topics.size !== data.topics.length) fail('guides.rs', '*', 'duplicate topic');
  const canonical = data.indexes.en;
  if (!canonical) return ['docs/tools/INDEX-en.md [en]: missing locale'];
  const baseline = new Map();
  for (const line of canonical.text.split(/\r?\n/)) {
    for (const match of links(line)) {
      if (match[2].startsWith(uriPrefix) && !match[2].startsWith(`${uriPrefix}index-`)) baseline.set(normalize(match[2], 'en'), actions(line).join(','));
    }
  }
  const canonicalActions = actions(canonical.text).sort().join(',');
  for (const lang of data.languages) {
    const index = data.indexes[lang];
    if (!index) { fail(`docs/tools/INDEX-${lang}.md`, lang, 'missing locale'); continue; }
    const { file, text } = index;
    for (const prefix of ['index', 'voice-transfer']) {
      const topic = `${prefix}-${lang}`;
      if (!topics.has(topic)) fail(file, lang, `missing topic ${topic}`);
      if (!data.pages[topic]) fail(file, lang, `missing page ${topic}`);
    }
    const found = new Set();
    const names = actions(text);
    if (names.sort().join(',') !== canonicalActions) fail(file, lang, `tool names differ from en: ${names.join(',')}`);
    if (!text.includes('RU-only; fallback: RU')) fail(file, lang, 'missing RU-only FAQ restriction');
    for (const line of text.split(/\r?\n/)) {
      for (const match of links(line)) {
        const target = match[2];
        if (target.startsWith(uriPrefix)) {
          const topic = target.slice(uriPrefix.length);
          if (!topics.has(topic)) fail(file, lang, `unknown guide ${topic}`);
          if (found.has(target)) fail(file, lang, `duplicate guide ${target}`);
          found.add(target);
          if (topic.startsWith('index-')) {
            const other = topic.slice(6);
            if (!data.languages.includes(other) || other === lang || match[1] !== other) fail(file, lang, `wrong language link ${target}`);
            continue;
          }
          const normalized = normalize(target, lang);
          if (!baseline.has(normalized)) fail(file, lang, `unexpected guide ${target}`);
          else if (baseline.get(normalized) !== actions(line).join(',')) fail(file, lang, `tool mismatch for ${target}`);
        } else if (!/^[a-z][a-z0-9+.-]*:/i.test(target) && !target.startsWith('//')) {
          const [path, fragment] = target.split('#');
          const local = path ? posix.normalize(posix.join(posix.dirname(file), path)) : file;
          try {
            const body = data.read(local);
            if (fragment && !anchors(body).has(decodeURIComponent(fragment))) fail(file, lang, `missing anchor ${target}`);
          } catch (error) { fail(file, lang, `missing local link ${target}: ${error.message}`); }
        }
      }
    }
    for (const target of baseline.keys()) {
      const expected = target.replace('-{lang}', `-${lang}`);
      if (!found.has(expected)) fail(file, lang, `missing guide ${expected}`);
    }
    for (const other of data.languages.filter((value) => value !== lang)) {
      const target = `${uriPrefix}index-${other}`;
      if (!found.has(target)) fail(file, lang, `missing guide ${target}`);
    }
    for (const topic of data.topics) {
      if (topic.startsWith('index-') || topic.startsWith('voice-transfer-') && topic !== `voice-transfer-${lang}`) continue;
      if (!found.has(`${uriPrefix}${topic}`)) fail(file, lang, `missing guide ${uriPrefix}${topic}`);
    }
  }
  return errors;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    const errors = validate(load());
    if (errors.length) { console.error(errors.join('\n')); process.exitCode = 1; }
    else console.log('Guide locale links are consistent');
  } catch (error) { console.error(error.message); process.exitCode = 1; }
}
