import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

const base = new URL('../../crates/speech-server/data/acting/', import.meta.url)
export function read(file) {
  assert.match(file, /^[a-z0-9-]+\.json$/)
  return JSON.parse(readFileSync(new URL(file, base), 'utf8'))
}

function strings(...values) {
  for (const value of values) assert.ok(typeof value === 'string' && value.trim() && value.isWellFormed())
}

const segmenter = new Intl.Segmenter(undefined, { granularity: 'grapheme' })
export function slice(text, range) {
  strings(text)
  assert.ok(Array.isArray(range) && range.length === 2)
  const units = [...text]
  const [start, end] = range
  assert.ok(Number.isInteger(start) && Number.isInteger(end) && 0 <= start && start < end && end <= units.length)
  // Segmenter reports UTF-16 indices; the fixtures count scalars before any normalization.
  const boundaries = new Set([...segmenter.segment(text)].map(part => part.index))
  boundaries.add(text.length)
  for (const index of range) {
    assert.ok(boundaries.has(units.slice(0, index).join('').length), 'range splits a grapheme')
  }
  return units.slice(start, end).join('')
}

function segments(row) {
  if (!Object.hasOwn(row, 'segments')) return
  assert.ok(Array.isArray(row.segments))
  let end = 0
  for (const span of row.segments) {
    strings(span.textLang, span.speechLang)
    assert.ok(span.range[0] >= end)
    assert.equal(slice(row.text, span.range), span.expected)
    end = span.range[1]
  }
}

export function validate(registry, load = read) {
  assert.equal(registry.schema, 1)
  assert.equal(registry.spec_revision, '1.4')
  assert.ok(Array.isArray(registry.corpora) && registry.corpora.length)
  registry.language_checks.forEach(segments)
  const ids = new Set()
  const profiles = new Set()
  const cases = new Set()
  return registry.corpora.map(entry => {
    strings(entry.id, entry.lang, entry.variant, entry.profile, entry.unit, entry.metric, entry.file)
    assert.ok(!ids.has(entry.id) && entry.id !== 'ru_hard')
    assert.ok(!profiles.has(entry.profile))
    ids.add(entry.id)
    profiles.add(entry.profile)
    const unit = { WER: 'word', CER: 'normalized_scalar', manual: 'listener' }[entry.metric]
    assert.equal(entry.unit, unit)
    if (entry.metric === 'manual') strings(entry.protocol)
    const c = load(entry.file)
    assert.equal(c.schema, registry.schema)
    assert.equal(c.spec_revision, registry.spec_revision)
    assert.equal(c.corpus, entry.id)
    assert.equal(c.profile, entry.profile)
    assert.equal(c.lang, entry.lang)
    strings(c.provenance)
    assert.doesNotMatch(JSON.stringify(c), /\.wav\b|[a-z]:[\\/]|"(?:voice_?id|path|asset_?id|embedding)"\s*:/i)
    assert.ok(Array.isArray(c.cases) && c.cases.length)
    const practice = new Set(c.cases.filter(row => row.holdout !== true).map(row => row.text))
    for (const row of c.cases) {
      strings(row.id, row.text, row.intent)
      assert.ok(!cases.has(row.id))
      cases.add(row.id)
      if (Object.hasOwn(row, 'holdout')) assert.equal(typeof row.holdout, 'boolean')
      if (row.holdout) assert.ok(!practice.has(row.text), 'holdout overlaps practice')
      if (row.range === null) assert.equal(row.focus, null)
      else assert.equal(slice(row.text, row.range), row.focus, row.id)
      if (row.pause) {
        slice(row.text, [0, row.pause.after])
        assert.ok(Number.isInteger(row.pause.ms) && row.pause.ms > 0)
      }
      segments(row)
    }
    for (const line of c.scene) {
      strings(line.role, line.text, line.state)
      if (line.focus) assert.ok(line.text.includes(line.focus))
    }
    for (const check of c.negative_tests) {
      assert.ok(Array.isArray(check) && check.length === 2)
      strings(...check)
    }
    return { entry, c }
  })
}

export const registry = read('speech-studio-acting-corpora.json')
export const corpora = validate(registry)
export const integration = read(registry.integration)
export const byId = new Map(corpora.flatMap(({ c }) => c.cases.map(row => [row.id, row])))
export const projects = [...registry.corpora.map(({ id }) => [id, 400, 200]),
  ['ru_hard', 200, 200], ['unknown_acting', 400, 400]].map(([corpus, baseline, target]) =>
  ({ method: 'POST', route: '/projects', body: { corpus }, baseline, target }))

export const focuses = { ru: ['RU03', 'RU17', 'RU01'], zh: ['ZH01', 'ZH02', 'ZH03'], contrast: ['RU02'] }
export const scene = [
  ['b1', 'hero', 'shared', 'ru', 'calm', 's1', byId.get('RU03')],
  ['b2', 'other', 'shared', 'ru', 'doubt', 's1', { text: 'Ты так говорил и вчера.', focus: null }],
  ['b3', 'hero', 'shared', 'ru', 'contained', 's1', byId.get('RU17')],
  ['b4', 'narrator', 'neutral', 'ru', 'neutral', 's1', { text: 'Он отвёл глаза.', focus: null }],
  ['b5', 'hero', 'shared', 'zh', 'contained', 's1', byId.get('ZH02')],
  ['b6', 'hero', 'shared', 'ru', 'calm', 's2', byId.get('RU01')],
].map(([id, role, castSlot, lang, state, sceneId, { text, focus }]) =>
  ({ id, role, castSlot, lang, state, sceneId, text, focus, audioParent: null }))

const setups = {
  U01: { scene: scene.slice(0, 2), initialProfile: 'calm@1', edit: 'hero' },
  U02: { cases: ['RU11', 'RU12'], samples: ['noise', 'whisper-proxy'], purpose: 'style' },
  U03: { cases: ['RU06'], omit: 'не', purpose: 'line' },
  U04: { scene, resume: 'b3', edit: 'b2', hide: 'b4' },
  U05: { cases: ['RU18', 'ZH05', 'ZH06'] },
  U06: { cases: ['RU10'], purpose: 'line', routes: ['unavailable', 'approved-handler'] },
  U07: { scene, edit: 'b3', cancelAfter: 'b2' },
  U08: { scene, accept: 'b3', offline: true },
}
export const cards = integration.cases.filter(row => row.id.startsWith('U')).map(row => ({
  ...row, ...setups[row.id], lines: setups[row.id].cases?.map(id => byId.get(id).text),
  checks: ['reopen', 'history', 'listen', 'export'],
}))
export const sameScript = [{ text: 'Je rentrerai demain.', speechLang: 'fr' },
  { text: 'I will return tomorrow.', speechLang: 'en' }]

export function signal(kind, rate = 16000) {
  assert.ok(['noise', 'whisper-proxy'].includes(kind))
  assert.ok(Number.isSafeInteger(rate) && rate > 0)
  let state = 107
  let previous = 0
  return Float32Array.from({ length: rate }, (_, i) => {
    state = Math.imul(1664525, state) + 1013904223 >>> 0
    const noise = state / 2 ** 31 - 1
    const t = i / rate
    const sample = kind === 'noise' ? noise * 0.45 + Math.sin(2 * Math.PI * 152 * t) * 0.04
      : (noise - previous) * Math.sin(Math.PI * 3 * t) ** 2 * 0.035
    previous = noise
    return sample
  })
}
