import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { corpora } from './fixtures.mjs'

const choices = ['left', 'right', 'tie', 'both_bad', 'skip']
const instruments = {
  identity: 'independent',
  manner: 'demo',
  naturalness: null,
  context: 'neighbor',
  words: null,
  focus: null,
  language: null,
  accent: null,
  stress: null,
  lexical_tone: null,
  mandarin_pronunciation: null,
}
const nonblank = value => typeof value === 'string' && value.trim().length > 0
const digest = bytes => createHash('sha256').update(bytes).digest('hex')

function validateSession({ seed, question, pairs, stage = 'practice', frozenSettings }, lang) {
  assert.ok(Number.isSafeInteger(seed) && Array.isArray(pairs) && pairs.length)
  assert.ok(typeof question === 'string' && Object.hasOwn(instruments, question))
  assert.ok(question !== 'stress' || lang === 'ru')
  assert.ok(!['lexical_tone', 'mandarin_pronunciation'].includes(question) || lang === 'zh')
  if (stage === 'practice') assert.equal(frozenSettings, undefined, 'frozenSettings is only for holdout')
  else {
    assert.ok(stage === 'holdout' && lang === 'zh' && nonblank(frozenSettings),
      'holdout requires a frozen settings receipt')
  }
}

function validateRow(row, session, corpus) {
  assert.equal(row.consent, true, 'consent required for all clips in each pair')
  for (const flag of ['repeat', 'natural']) {
    if (Object.hasOwn(row, flag)) assert.equal(typeof row[flag], 'boolean', flag)
  }
  const item = corpus.cases.find(x => x.id === row.id)
  assert.ok(item && (item.holdout === true) === (session.stage === 'holdout'), 'case outside requested split')
  if (session.question === 'focus') assert.ok(item.focus)
  const ref = instruments[session.question]
  assert.ok(nonblank(row.a) && nonblank(row.b) && (!ref || nonblank(row[ref])), 'missing audio path')
  if (ref === 'independent') assert.ok(row[ref] !== row.a && row[ref] !== row.b)
}

function pcm(bytes) {
  assert.ok(Buffer.isBuffer(bytes) && bytes.length > 44 && bytes.length % 2 === 0)
  assert.equal(bytes.toString('latin1', 0, 4), 'RIFF')
  assert.equal(bytes.readUInt32LE(4), bytes.length - 8)
  assert.equal(bytes.toString('latin1', 8, 16), 'WAVEfmt ')
  assert.equal(bytes.readUInt32LE(16), 16)
  assert.equal(bytes.readUInt16LE(20), 1)
  assert.equal(bytes.readUInt16LE(22), 1)
  const sampleRate = bytes.readUInt32LE(24)
  assert.ok(sampleRate > 0, 'invalid sample rate')
  assert.equal(bytes.readUInt32LE(28), 2 * sampleRate, 'invalid byte rate')
  assert.equal(bytes.readUInt16LE(32), 2)
  assert.equal(bytes.readUInt16LE(34), 16)
  assert.equal(bytes.toString('latin1', 36, 40), 'data')
  assert.equal(bytes.readUInt32LE(40), bytes.length - 44)
  return bytes
}

// Bind the answer code to the private split, presentation and exact recordings.
function trialCode(key, index, { row, repeat, left, hashes }) {
  return digest(JSON.stringify([key.seed, key.question, key.profile, key.stage, key.frozenSettings,
    index, row.id, row.natural, repeat, left, hashes])).slice(0, 16)
}

export function packet(input, load) {
  const { seed, lang, fluent, question, pairs, stage, frozenSettings } = input
  const pilot = corpora.find(item => item.entry.lang === lang)
  assert.ok(pilot, 'unknown language')
  const { entry, c } = pilot
  assert.equal(fluent, entry.variant)
  validateSession(input, lang)
  for (const row of pairs) validateRow(row, input, c)

  let counter = 0
  const random = () => parseInt(digest(JSON.stringify([seed, question, counter++])).slice(0, 8), 16)
  const key = { seed, question, profile: entry.profile, pairs: [] }
  if (stage === 'holdout') Object.assign(key, { stage, frozenSettings })
  const tasks = []
  const ref = instruments[question]
  for (const row of pairs) {
    const clips = [pcm(load(row.a)), pcm(load(row.b))]
    if (ref) clips.push(pcm(load(row[ref])))
    if (ref === 'independent') {
      assert.ok(!clips[2].equals(clips[0]) && !clips[2].equals(clips[1]), 'identity clip must be independent')
    }
    const hashes = clips.map(digest)
    const audio = clips.map(bytes => bytes.toString('base64'))
    for (let repeat = 0; repeat <= (row.repeat ? 1 : 0); repeat++) {
      const left = random() % 2
      const pair = { row: structuredClone(row), repeat, left: left ? 'b' : 'a', hashes }
      const code = trialCode(key, key.pairs.length, pair)
      key.pairs.push({ code, ...pair })
      const task = { code, left: audio[left], right: audio[1 - left] }
      if (ref) task.context = audio[2]
      tasks.push(task)
    }
  }
  assert.equal(new Set(tasks.map(task => task.code)).size, tasks.length, 'duplicate trial code')
  for (let i = tasks.length - 1; i > 0; i--) {
    const j = random() % (i + 1)
    ;[tasks[i], tasks[j]] = [tasks[j], tasks[i]]
  }
  return { key, listener: { question, tasks } }
}

export function journal(key, answers) {
  const pilot = corpora.find(item => item.entry.profile === key.profile)
  assert.ok(pilot, 'unknown profile')
  validateSession(key, pilot.entry.lang)
  assert.ok(Array.isArray(answers))
  const rows = new Map(answers.map(answer => [answer.code, answer]))
  assert.equal(rows.size, answers.length, 'duplicate answer code')
  const codes = new Set()
  const records = key.pairs.map((pair, index) => {
    const { code, row, repeat, left } = pair
    validateRow(row, key, pilot.c)
    assert.ok(!codes.has(code), 'duplicate trial code')
    codes.add(code)
    assert.ok(left === 'a' || left === 'b')
    assert.ok(repeat === 0 || (repeat === 1 && row.repeat === true))
    assert.equal(code, trialCode(key, index, pair), 'trial key mismatch')
    const answer = rows.has(code) ? rows.get(code) : { choice: 'skip', reason: 'missing' }
    rows.delete(code)
    const { choice } = answer
    assert.ok(choices.includes(choice))
    const result = choice === 'left' ? left : choice === 'right' ? (left === 'a' ? 'b' : 'a') : choice
    const scored = choice !== 'skip' && ['naturalness', 'context'].includes(key.question)
    if (scored) {
      for (const score of [answer.leftScore, answer.rightScore]) {
        assert.ok(Number.isInteger(score) && score >= 1 && score <= 5)
      }
    } else {
      assert.ok(!('leftScore' in answer || 'rightScore' in answer), 'unexpected scores')
    }
    if (choice === 'skip') {
      assert.ok(!('leftText' in answer || 'rightText' in answer), 'ambiguous skip')
    } else if (['focus', 'words', 'mandarin_pronunciation'].includes(key.question)
      || 'leftText' in answer || 'rightText' in answer) {
      assert.ok(nonblank(answer.leftText) && nonblank(answer.rightText))
    }
    return { code, id: row.id, repeat, control: row.natural === true, answer, left, result }
  })
  assert.equal(rows.size, 0, 'unknown answer code')
  const primary = records.filter(record => !record.repeat && !record.control)
  const totals = Object.fromEntries(['a', 'b', 'tie', 'both_bad', 'skip'].map(result =>
    [result, primary.filter(record => record.result === result).length]))
  const n = primary.length - totals.skip
  return {
    profile: key.profile, question: key.question,
    ...(key.stage === 'holdout' ? { stage: key.stage, frozenSettings: key.frozenSettings } : {}),
    records, totals, n,
    mannerScore: n && key.question === 'manner' ? (totals.b + totals.tie * 0.5) / n : null,
  }
}
