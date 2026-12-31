import test from 'node:test';
import assert from 'node:assert/strict';
import { load, validate } from './check-tools-guide-locales.mjs';
import { ORDER, STRINGS } from '../docs/site/strings.mjs';
import { voiceName } from '../docs/site/samples.mjs';

test('the local guide indexes agree', () => {
  assert.deepEqual(validate(load()), []);
});

test('all seven pages have matching keys, nonempty text and the same screenshot IDs', () => {
  assert.deepEqual([...ORDER].sort(), ['en', 'es', 'fr', 'pt', 'ru', 'tr', 'zh']);
  function check(value, reference, path) {
    if (typeof reference === 'string') {
      assert.equal(typeof value, 'string', path);
      assert.ok(value.trim(), path);
      return;
    }
    assert.equal(Array.isArray(value), Array.isArray(reference), path);
    assert.deepEqual(Object.keys(value).sort(), Object.keys(reference).sort(), path);
    for (const key of Object.keys(reference)) check(value[key], reference[key], path + '.' + key);
  }
  for (const lang of ORDER) {
    check(STRINGS[lang], STRINGS.en, lang);
    assert.deepEqual(STRINGS[lang].shots.map(([id]) => id), STRINGS.en.shots.map(([id]) => id));
    assert.deepEqual(Object.keys(STRINGS[lang].langNames).sort(), [...ORDER].sort());
  }
  assert.equal(voiceName('', 'tr'), 'modelin kendi sesi');
});

test('Turkish guide registration and incoming index links are required', () => {
  assert.equal(load().pages['index-tr'].file, 'docs/tools/INDEX-tr.md');
  assert.match(altered(data => { delete data.pages['index-tr']; }), /missing page index-tr/);
  assert.match(altered(data => {
    data.indexes.en.text = data.indexes.en.text.replace('studio://guide/index-tr', 'studio://guide/index-fr');
  }), /missing guide studio:\/\/guide\/index-tr/);
});

test('bundled news covers every guide language and matches the platform notice', () => {
  const { read } = load();
  const news = JSON.parse(read('frontend/src/data/news.json'));
  const pack = JSON.parse(read('frontend/src/locales/additions/fk067.json'));
  for (const lang of ORDER) {
    assert.deepEqual(pack[lang].availability, { title: news[1].title[lang], body: news[1].body[lang] });
  }
  for (const item of news) {
    for (const field of [item.title, item.body]) {
      assert.deepEqual(Object.keys(field).sort(), [...ORDER].sort(), item.id);
      assert.ok(ORDER.every(lang => field[lang].trim()), item.id);
      assert.notEqual(field.tr, field.en, item.id);
    }
    assert.deepEqual(item.body.tr.match(/https?:\/\/[^\s)]+/g), item.body.en.match(/https?:\/\/[^\s)]+/g), item.id);
  }
});

function altered(change) {
  const data = load();
  data.languages = [...data.languages];
  data.topics = [...data.topics];
  data.indexes = Object.fromEntries(Object.entries(data.indexes).map(([lang, index]) => [lang, { ...index }]));
  change(data);
  return validate(data).join('\n');
}

test('rejects an invalid target and a wrong-language target', () => {
  const invalid = altered((data) => { data.indexes.ru.text = data.indexes.ru.text.replace('studio://guide/tags', 'studio://guide/not-a-guide'); });
  assert.match(invalid, /INDEX-ru\.md \[ru\]: unknown guide not-a-guide/);
  const wrong = altered((data) => { data.indexes.ru.text = data.indexes.ru.text.replace('voice-transfer-ru', 'voice-transfer-en'); });
  assert.match(wrong, /INDEX-ru\.md \[ru\]: unexpected guide studio:\/\/guide\/voice-transfer-en/);
});

test('rejects missing locale, missing tool, and obsolete tool', () => {
  assert.match(altered((data) => { delete data.indexes.fr; }), /INDEX-fr\.md \[fr\]: missing locale/);
  assert.match(altered((data) => { delete data.pages['voice-transfer-fr']; }), /missing page voice-transfer-fr/);
  assert.match(altered((data) => { data.indexes.fr.text = data.indexes.fr.text.replace('`job_get`', ''); }), /tool names differ/);
  assert.match(altered((data) => { data.indexes.fr.text = data.indexes.fr.text.replace('`job_get`', '`old_job`'); }), /old_job/);
});

test('rejects duplicate guide targets', () => {
  const errors = altered((data) => { data.indexes.es.text += '\n[again](studio://guide/tags)\n'; });
  assert.match(errors, /duplicate guide studio:\/\/guide\/tags/);
});

test('rejects a missing local anchor', () => {
  const errors = altered((data) => { data.indexes.fr.text += '\n[broken](INDEX-fr.md#not-a-heading)\n'; });
  assert.match(errors, /INDEX-fr\.md \[fr\]: missing anchor INDEX-fr\.md#not-a-heading/);
});

test('rejects the same label pointing at a different topic', () => {
  const errors = altered((data) => { data.indexes.ru.text = data.indexes.ru.text.replace('studio://guide/tags', 'studio://guide/higgs'); });
  assert.match(errors, /duplicate guide|tool mismatch/);
});

test('rejects a missing explicit FAQ restriction', () => {
  for (const lang of ORDER) {
    const errors = altered((data) => {
      data.indexes[lang].text = data.indexes[lang].text.replaceAll('RU-only; fallback: RU', 'all platforms');
    });
    assert.ok(errors.includes(`INDEX-${lang}.md [${lang}]: missing RU-only FAQ restriction`), lang);
  }
});
