import test from 'node:test';
import assert from 'node:assert/strict';
import { load, validate } from './check-tools-guide-locales.mjs';

test('the local guide indexes agree', () => {
  assert.deepEqual(validate(load()), []);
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
  const errors = altered((data) => { data.indexes.pt.text = data.indexes.pt.text.replace('RU-only; fallback: RU', 'all platforms'); });
  assert.match(errors, /missing RU-only FAQ restriction/);
});
