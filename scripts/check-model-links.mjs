import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { resolve, dirname } from 'node:path';

const languages = ['en', 'ru', 'zh', 'es', 'fr', 'pt'];
const start = '<!-- downloads:start -->';
const end = '<!-- downloads:end -->';

function visibleMarkdown(text) {
  return text.replace(/<!--[\s\S]*?-->/g, '')
    .replace(/^ {0,3}(`{3,}|~{3,})[^\n]*\n[\s\S]*?^ {0,3}\1[ \t]*$/gm, '')
    .replace(/(`+)([\s\S]*?)\1/g, '');
}

function links(text, target) {
  const result = [];
  for (const match of visibleMarkdown(text).matchAll(/(?<!!)\[[^\]]+\]\(([^\s)]+)(?:\s+"[^"]*")?\)/g)) {
    const destination = match[1].replace(/^\.\//, '');
    const [path, ...fragment] = destination.split('#');
    if (path === target && fragment.length <= 1 && (fragment.length === 0 || fragment[0])) {
      result.push(fragment[0]);
    }
  }
  return result;
}

function hasAnchor(text, anchor) {
  for (const tag of visibleMarkdown(text).matchAll(/<[A-Za-z][^<>]*>/g)) {
    for (const attribute of tag[0].matchAll(/\s+([^\s=/>]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+)))?/g)) {
      if (attribute[1].toLowerCase() === 'id' && attribute.slice(2).includes(anchor)) return true;
    }
  }
  return false;
}

export function validateModelLinks(files) {
  const errors = [];
  for (const lang of languages) {
    const suffix = lang === 'en' ? '' : `.${lang}`;
    const readme = `README${suffix}.md`;
    const models = `MODELS${suffix}.md`;
    const source = files[readme];
    const target = files[models];
    if (typeof source !== 'string' || typeof target !== 'string') {
      errors.push(`${readme} or ${models}: missing file`);
      continue;
    }
    for (const [text, name, destination, other] of [[source, readme, models, target], [target, models, readme, source]]) {
      const found = links(text, destination);
      if (!found.length) errors.push(`${name}: missing link to ${destination}`);
      else if (found.some(anchor => anchor !== undefined && !hasAnchor(other, anchor))) {
        errors.push(`${name}: link anchor missing in ${destination}`);
      }
    }
    if (source.includes(start) || source.includes(end) ||
        /^\s*\|[^\n]*(?:Files \(direct links\)|Файлы \(прямые ссылки\)|文件（直接链接）|Archivos \(enlaces directos\)|Fichiers \(liens directs\)|Arquivos \(links diretos\))[^\n]*\|/m.test(source)) {
      errors.push(`${readme}: download table remains`);
    }
    const starts = [...target.matchAll(/<!-- downloads:start -->/g)];
    const ends = [...target.matchAll(/<!-- downloads:end -->/g)];
    if (starts.length !== 1 || ends.length !== 1 || starts[0].index >= ends[0].index) {
      errors.push(`${models}: expected one ordered marker pair`);
      continue;
    }
    const block = target.slice(starts[0].index + start.length, ends[0].index).trim();
    const lines = block.split(/\r?\n/);
    const separator = /^\s*\|\s*:?-{3,}:?\s*(?:\|\s*:?-{3,}:?\s*)+\|\s*$/;
    const cells = line => line.trim().slice(1, -1).split(/(?<!\\)\|/).map(cell => cell.trim());
    if (lines.length < 3 || !lines.every(line => /^\s*\|.+\|\s*$/.test(line)) ||
        !separator.test(lines[1]) || lines.filter(line => separator.test(line)).length !== 1 ||
        lines.some(line => cells(line).length !== cells(lines[1]).length) ||
        !cells(lines[0]).some(Boolean) || !lines.slice(2).some(line => cells(line).some(Boolean))) {
      errors.push(`${models}: expected one nonempty download table`);
    }
  }
  return errors;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
  const files = {};
  try {
    for (const lang of languages) {
      const suffix = lang === 'en' ? '' : `.${lang}`;
      for (const prefix of ['README', 'MODELS']) {
        const name = `${prefix}${suffix}.md`;
        files[name] = readFileSync(resolve(root, name), 'utf8');
      }
    }
    const errors = validateModelLinks(files);
    if (errors.length) {
      for (const error of errors) console.error(error);
      process.exitCode = 1;
    } else console.log('Model links and download tables are valid');
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
