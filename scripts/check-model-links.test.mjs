import test from 'node:test';
import assert from 'node:assert/strict';
import { validateModelLinks } from './check-model-links.mjs';

function fixture() {
  const files = {};
  for (const lang of ['en', 'ru', 'zh', 'es', 'fr', 'pt']) {
    const suffix = lang === 'en' ? '' : `.${lang}`;
    files[`README${suffix}.md`] = `[Models](./MODELS${suffix}.md#downloads)\n<a id="readme"></a>`;
    files[`MODELS${suffix}.md`] = `[Back](README${suffix}.md#readme)\n<a id="downloads"></a>\n<!-- downloads:start -->\n| File | Size |\n|---|---|\n| x | 1 |\n<!-- downloads:end -->`;
  }
  return files;
}

test('accepts six paired pages with explicit anchors', () => {
  assert.deepEqual(validateModelLinks(fixture()), []);
  const files = fixture();
  files['README.md'] = files['README.md'].replace('./MODELS.md#downloads', 'MODELS.md');
  files['MODELS.md'] = files['MODELS.md'].replace('README.md#readme', 'README.md');
  assert.deepEqual(validateModelLinks(files), []);
});

test('rejects missing and misleading links and anchors', () => {
  for (const broken of ['MODELS.ru.md', 'MODELS.md.txt', 'https://example.com/MODELS.md', 'MODELS.md#missing']) {
    const files = fixture();
    files['README.md'] = files['README.md'].replace('./MODELS.md#downloads', broken);
    assert.notEqual(validateModelLinks(files).length, 0, broken);
  }
  const files = fixture();
  files['MODELS.ru.md'] = files['MODELS.ru.md'].replace('README.ru.md#readme', 'README.md#readme');
  assert.notEqual(validateModelLinks(files).length, 0);
  const missing = fixture();
  delete missing['MODELS.pt.md'];
  assert.notEqual(validateModelLinks(missing).length, 0);
});

test('rejects old, missing, duplicated, reversed and empty blocks', () => {
  for (const block of ['', '<!-- downloads:start -->', '<!-- downloads:end --><!-- downloads:start -->', '<!-- downloads:start --><!-- downloads:start --><!-- downloads:end -->', '<!-- downloads:start --><!-- downloads:end --><!-- downloads:end -->', '<!-- downloads:start -->\n<!-- downloads:end -->']) {
    const files = fixture();
    files['MODELS.md'] = files['MODELS.md'].replace(/<!-- downloads:start -->[\s\S]*?<!-- downloads:end -->/, block);
    assert.notEqual(validateModelLinks(files).length, 0, block);
  }
  const files = fixture();
  files['README.md'] += '\n<!-- downloads:start -->';
  assert.notEqual(validateModelLinks(files).length, 0);
  const unmarked = fixture();
  unmarked['README.md'] += '\n| Component | Files (direct links) | Size |\n|---|---|---|\n| x | [x](https://example.com/x) | 1 |';
  assert.notEqual(validateModelLinks(unmarked).length, 0);
  const doubled = fixture();
  doubled['MODELS.md'] = doubled['MODELS.md'].replace('<!-- downloads:end -->', '| Second | Table |\n|---|---|\n| y | 2 |\n<!-- downloads:end -->');
  assert.notEqual(validateModelLinks(doubled).length, 0);
});

test('rejects a commented-out link', () => {
  const files = fixture();
  files['README.md'] = files['README.md'].replace('[Models](./MODELS.md#downloads)', '<!-- [Models](./MODELS.md#downloads) -->');
  assert.match(validateModelLinks(files).join('\n'), /README\.md: missing link/);
});

test('rejects a link shown as inline code', () => {
  const files = fixture();
  files['README.md'] = files['README.md'].replace('[Models](./MODELS.md#downloads)', '`[Models](./MODELS.md#downloads)`');
  assert.match(validateModelLinks(files).join('\n'), /README\.md: missing link/);
});

test('rejects a data-id in place of an explicit id', () => {
  const files = fixture();
  files['MODELS.md'] = files['MODELS.md'].replace('id="downloads"', 'data-id="downloads"');
  assert.match(validateModelLinks(files).join('\n'), /README\.md: link anchor missing/);
});

test('rejects an anchor appearing only in a comment', () => {
  const files = fixture();
  files['MODELS.md'] = files['MODELS.md'].replace('<a id="downloads"></a>', '<!-- <a id="downloads"></a> -->');
  assert.match(validateModelLinks(files).join('\n'), /README\.md: link anchor missing/);
});

test('rejects a commented-out return link', () => {
  const files = fixture();
  files['MODELS.md'] = files['MODELS.md'].replace('[Back](README.md#readme)', '<!-- [Back](README.md#readme) -->');
  assert.match(validateModelLinks(files).join('\n'), /MODELS\.md: missing link/);
});

test('rejects a table with empty data cells', () => {
  const files = fixture();
  files['MODELS.md'] = files['MODELS.md'].replace('| x | 1 |', '| | |');
  assert.match(validateModelLinks(files).join('\n'), /MODELS\.md: expected one nonempty download table/);
});

test('rejects a header with a different column count', () => {
  const files = fixture();
  files['MODELS.md'] = files['MODELS.md'].replace('| File | Size |', '| File |');
  assert.match(validateModelLinks(files).join('\n'), /MODELS\.md: expected one nonempty download table/);
});

test('rejects a data row with a different column count', () => {
  const files = fixture();
  files['MODELS.md'] = files['MODELS.md'].replace('| x | 1 |', '| x |');
  assert.match(validateModelLinks(files).join('\n'), /MODELS\.md: expected one nonempty download table/);
});
