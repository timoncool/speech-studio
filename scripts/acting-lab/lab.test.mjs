import assert from 'node:assert/strict'
import test from 'node:test'
import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { byId, cards, corpora, focuses, integration, projects, registry, scene,
  signal, slice, validate } from './fixtures.mjs'
import { approveAnchor, drama, matrix, plan, referencePlan, verifyPair } from './plan.mjs'
import { journal, packet } from './blind.mjs'
import { content } from './measures.mjs'

const data = new URL('../../crates/speech-server/data/', import.meta.url)
const inputs = {
  'acting-corpora': 'd28b9f8bb4dfc574bbfdf10f74070cac573dcbdffebdd3e3d4ba541533e3de83',
  'acting-integration': '47aa77b5a144db7017401b209de3bbb649ea6817786e8316afdf9df638c23525',
  'ru-acting': 'a1f1063303acea78bd076c5fe263523d17c30f205ef2d28d5f9087ae67e5b293',
  'zh-acting': '3da3452de113cbb5d4263897ecabe5005ed3bf88e3e8a29b18e12bb96dac0388',
}

for (const [name, expected] of Object.entries(inputs)) {
  test('v1.4 fixture: ' + name, () => {
    const file = new URL('acting/speech-studio-' + name + '.json', data)
    const source = readFileSync(file, 'utf8').replaceAll('\r\n', '\n')
    assert.equal(createHash('sha256').update(source).digest('hex'), expected)
  })
}

test('baseline K9 unchanged, A12 cases, matrix and synthetic U projects', () => {
  const source = readFileSync(new URL('ru_hard_corpus.tsv', data), 'utf8')
  const bytes = Buffer.from(source.replaceAll('\r\n', '\n'))
  assert.equal(createHash('sha1').update('blob ' + bytes.length + '\0').update(bytes).digest('hex'),
    'e12ac3932b38c4f8fb47d283b400b55e35af4bb9')
  assert.deepEqual(projects.map(x => [x.body.corpus, x.baseline, x.target]),
    [['ru_acting', 400, 200], ['zh_acting', 400, 200], ['ru_hard', 200, 200], ['unknown_acting', 400, 400]])
  assert.equal(new Set(integration.cases.map(x => x.id)).size, 47)
  assert.equal(integration.cases.filter(x => x.track === 'baseline').length, 29)
  assert.deepEqual(cards.map(card => card.id), ['U01', 'U02', 'U03', 'U04', 'U05', 'U06', 'U07', 'U08'])
  for (const card of cards) {
    assert.ok((card.scene ?? card.lines).length && card.action && card.expected)
    assert.deepEqual(card.checks, ['reopen', 'history', 'listen', 'export'])
  }
  assert.deepEqual(scene.map(block => block.id), ['b1', 'b2', 'b3', 'b4', 'b5', 'b6'])
  assert.equal(scene[0].castSlot, scene[1].castSlot)
  assert.notEqual(scene[0].role, scene[1].role)
  assert.equal(scene[2].state, scene[4].state)
  assert.notEqual(scene[2].lang, scene[4].lang)
  assert.equal(scene[5].state, scene[0].state)
  assert.ok(scene.every(block => block.audioParent === null))
  assert.equal(drama.renders.length, 3)
  assert.equal(drama.renders[1].source, drama.renders[2].source)
  assert.notEqual(drama.renders[0].source, drama.renders[1].source)
})

test('Mandarin contrasts use clean voiced lines and private listening keys', () => {
  const { entry, c } = corpora.find(x => x.c.corpus === 'zh_acting')
  assert.equal(entry.metric, 'CER')
  const practice = c.cases.filter(x => !x.holdout)
  assert.deepEqual(practice.map(x => x.id), Array.from({ length: 32 }, (_, i) => 'ZH' + String(i + 1).padStart(2, '0')))
  const added = practice.slice(18)
  assert.deepEqual(added.map(x => slice(x.text, x.range)),
    ['十四', '四十', '花儿', '桌子', '买米', '想买米', '一杯', '一次', '不会', '不喝', '单', '单人票', '音乐', '快乐'])
  assert.equal(added[0].text.replace('十四', '四十'), added[1].text)
  for (const x of added) {
    assert.match(x.text, /^\p{Script=Han}+[。]$/u)
    assert.ok(x.note && !x.text.includes(x.note))
  }
  assert.equal(byId.get('ZH24').text.replace('想', ''), byId.get('ZH23').text)
  const pairs = added.map(x => ({ id: x.id, a: 'A', b: 'B', independent: 'R', consent: true }))
  const request = { seed: 17, lang: 'zh', fluent: entry.variant, pairs }
  for (const question of ['mandarin_pronunciation', 'lexical_tone', 'naturalness', 'identity']) {
    const { listener, key } = packet({ ...request, question }, wav)
    assert.equal(key.pairs.length, added.length)
    assert.equal(listener.tasks.length, added.length)
    assert.doesNotMatch(JSON.stringify(listener), /ZH(?:19|2[0-4])|花儿|mǎi|huār/)
    assert.ok(listener.tasks.every(t => Boolean(t.context) === (question === 'identity')))
    if (question === 'mandarin_pronunciation') {
      const code = listener.tasks[0].code
      assert.throws(() => journal(key, [{ code, choice: 'tie' }]))
      const result = journal(key, [{ code, choice: 'both_bad', leftText: 'unclear', rightText: 'separate ér' }])
      assert.equal(result.totals.both_bad, 1)
      assert.equal(result.totals.skip, added.length - 1)
      assert.equal(result.mannerScore, null)
    }
  }
  assert.throws(() => packet({ ...request, question: 'stress' }, wav))
  assert.throws(() => packet({ ...input, question: 'mandarin_pronunciation' }, wav))
  assert.throws(() => packet({ ...input, question: 'lexical_tone' }, wav))
})

test('held-out Mandarin lines are a private disjoint split with frozen settings', () => {
  const { entry, c } = corpora.find(x => x.c.corpus === 'zh_acting')
  const holdout = c.cases.filter(x => x.holdout)
  assert.deepEqual(holdout.map(x => x.id), ['ZHA01', 'ZHA02', 'ZHA03', 'ZHA04'])
  const trainingTexts = new Set(c.cases.filter(x => !x.holdout).map(x => x.text))
  assert.ok(holdout.every(x => !trainingTexts.has(x.text) && x.dictionary_pinyin && x.note &&
    /^\p{Script=Han}+[。]$/u.test(x.text)))
  assert.deepEqual(c.cases.filter(x => x.dictionary_pinyin && !x.holdout).map(x => x.dictionary_pinyin),
    ['shí sì', 'sì shí', 'huār', 'zhuōzi', 'mǎi mǐ', 'xiǎng mǎi mǐ', 'yī bēi', 'yī cì',
      'bù huì', 'bù hē', 'shàn', 'dān rén piào', 'yīn yuè', 'kuài lè'])
  const pairs = holdout.map(x => ({ id: x.id, a: 'A', b: 'B', consent: true }))
  const request = { seed: 17, lang: 'zh', fluent: entry.variant, question: 'mandarin_pronunciation', pairs }
  assert.throws(() => packet(request, wav))
  assert.throws(() => packet({ ...request, stage: 'holdout' }, wav))
  const frozen = { ...request, stage: 'holdout', frozenSettings: 'take-configuration-17' }
  assert.throws(() => packet({ ...frozen, pairs: [...pairs, { ...pairs[0], id: 'ZH25' }] }, wav))
  assert.throws(() => packet({ ...input, stage: 'holdout', frozenSettings: 'settings' }, wav))
  assert.throws(() => packet({ ...input, frozenSettings: 'settings' }, wav))
  const { key, listener } = packet(frozen, wav)
  assert.equal(listener.tasks.length, 4)
  assert.doesNotMatch(JSON.stringify(listener), /holdout|ZHA0|yī|zēng|take-configuration/)
  assert.equal(journal(key, []).frozenSettings, 'take-configuration-17')
  assert.equal(journal(key, []).totals.skip, 4)
  for (const frozenSettings of [undefined, null, '', ' \t', true, 1, {}, ['settings']]) {
    assert.throws(() => packet({ ...frozen, frozenSettings }, wav))
    assert.throws(() => journal({ ...key, frozenSettings }, []))
  }
  assert.throws(() => journal({ ...key, frozenSettings: 'other-receipt' }, []))
  assert.throws(() => journal({ ...key, stage: 'practice', frozenSettings: undefined }, []))
})

test('exact scalar spans, grapheme boundaries and third listener-only configuration', () => {
  assert.equal(byId.size, 60)
  const fr = { id: 'fr_trial', profile: 'fr-pilot-1', metric: 'manual', unit: 'listener',
    lang: 'fr', variant: 'Français', protocol: 'Transcribe independently', file: 'trial.json' }
  const pilot = { schema: 1, spec_revision: '1.4', corpus: fr.id, profile: fr.profile, lang: fr.lang,
    provenance: 'Synthetic', scene: [], negative_tests: [], cases: [
      { id: 'FR01', text: 'Je rentrerai demain.', intent: 'date', focus: 'demain', range: [13, 19] },
    ] }
  const check = () => validate({ ...registry, corpora: [fr] }, () => pilot)
  assert.equal(check()[0].entry.metric, 'manual')
  pilot.cases[0].range = [13, 18]
  assert.throws(check)
  pilot.cases[0].range = [13, 19]
  pilot.cases[0].path = 'secret.wav'
  assert.throws(check)
  assert.throws(() => slice('Cafe\u0301', [3, 4]))
  assert.throws(() => slice('a\r\nb', [0, 2]))
  assert.throws(() => slice('\ud800', [0, 1]))
  assert.throws(() => validate({ ...registry, corpora: [...registry.corpora, registry.corpora[0]] }))
  for (const [id, expected] of [['RU19', [33, 39]], ['ZH14', [10, 12]]]) {
    const { text, range } = byId.get(id)
    assert.ok(text.includes('\r\n'))
    assert.deepEqual(range.map(i => [...text].slice(0, i).join('').length), expected)
  }
  for (const id of ['RU19', 'RU20', 'ZH08']) {
    const { text, focus, range } = byId.get(id)
    assert.equal([...text.slice(0, text.lastIndexOf(focus))].length, range[0])
  }
})

const projected = {
  RU07: ['пятнадцать тридцать', 'пятн+адцать тр+идцать'],
  RU18: ['вернулся', 'верн+улся'], RU19: ['сказал', 'сказ+ал'], RU20: ['всё', 'всё'],
  ZH02: ['明天', '明天'], ZH07: ['十五点三十分', '十五点三十分'], ZH08: ['等等', '等等'], ZH14: ['明天', '明天'],
}

for (const { c } of corpora) {
  test(c.lang + ': focus contrasts, negative checks, scene, normalized and stressed anchors', () => {
    const rows = focuses[c.lang].map(id => byId.get(id))
    assert.equal(new Set(rows.map(x => x.text)).size, 1)
    assert.equal(new Set(rows.map(x => x.focus)).size, 3)
    assert.equal(c.negative_tests.length, c.lang === 'ru' ? 15 : 7)
    assert.equal(c.scene.length, c.lang === 'ru' ? 8 : 4)
    const edges = []
    for (const a of c.alignment_checks) {
      const row = byId.get(a.case_id)
      if (a.expected === 'project') {
        assert.deepEqual([slice(a.normalized, a.normalized_range), slice(a.stressed, a.stressed_range)],
          projected[row.id])
      } else {
        assert.equal(a.expected, 'blocked_422')
        assert.equal(slice(row.text, a.atomic_source), '15:30')
        assert.equal(a.normalized_range, null)
        assert.equal(a.stressed_range, null)
        const [lo, hi] = a.atomic_source
        const [start, end] = row.range
        assert.ok((lo === start && end < hi) || (lo < start && end === hi))
        edges.push(row.focus)
      }
    }
    assert.deepEqual(edges.sort(), ['15', '30'])
  })

  test(c.lang + ': Higgs contract, not Drama nor an engine execution', () => {
    const base = c.continuation_base
    assert.equal(base.engine, 'higgs')
    assert.equal(c.continuation_checks.length, 15)
    for (const { patch, events, allow, id } of c.continuation_checks) {
      const target = { ...base, ...patch }
      const stable = ['characterId', 'styleRev', 'moodId', 'sceneId', 'voiceFingerprint', 'lang', 'pronunciationProfile']
        .every(field => target[field] === base[field])
      assert.equal(stable && target.pinned && target.eligible && !target.own_ref && target.continuation
        && events.every(event => event === 'narrator'), allow, id)
    }
  })

  test(c.lang + ': paired clone receipts, held-out controls, route budgets', () => {
    const plans = referencePlan(c)
    assert.equal(plans.length, c.lang === 'ru' ? 10 : 5)
    for (const p of plans) {
      if (p.stage === 'new-anchor') {
        const approval = { caseId: p.anchor, lang: c.lang, accepted: true, transcript: byId.get(p.anchor).text,
          origin: 'capture', hash: 'anchor', independentReference: 'other', sourceIsAnchor: false, heldOutHeard: false }
        assert.equal(approveAnchor(p, approval).status, 'ready')
        assert.throws(() => approveAnchor(p, { ...approval, heldOutHeard: true }))
        assert.throws(() => approveAnchor(p, { ...approval, independentReference: 'anchor' }))
        assert.throws(() => approveAnchor(p, { ...approval, accepted: false }))
        assert.equal(p.status, 'skipped: no approved anchor')
        continue
      }
      const shared = { ...p, engine_build: 'test', model_hash: 'stub', voice: 'target',
        wav_hash: 'same-segment', sample_range: [120, 12000], seed: 42, sampling: { top_k: 10 } }
      const exact = p.refLang === 'ru' ? 'Я здесь.' : '我在这里。'
      const a = { ...shared, requested: 'in_context', effective: 'in_context', exactTranscript: exact, reference_text: exact }
      const b = { ...shared, requested: 'x_vector_only', effective: 'x_vector_only', x_vector_only_mode: true }
      verifyPair(p, a, b)
      assert.throws(() => verifyPair(p, { ...a, voiceKind: 'preset' }, b))
      assert.throws(() => verifyPair(p, { ...a, sample_range: [1, 1] }, { ...b, sample_range: [1, 1] }))
      for (const field of p.fixed) assert.throws(() => verifyPair(p, a, { ...b, [field]: 'changed' }))
      assert.throws(() => verifyPair(p, a, { ...b, reference_text: exact }))
      assert.throws(() => verifyPair(p, { ...a, reference_text: 'translation' }, b))
      assert.throws(() => verifyPair(p, { ...a, x_vector_only_mode: false }, b))
      assert.throws(() => verifyPair(p, a, { ...b, effective: 'in_context' }))
    }
    for (const route of ['style', 'line', 'VC', 'rank_only']) {
      const conditions = matrix(c.lang, route)
      assert.equal(conditions.length, 96)
      assert.equal(new Set(conditions.map(x => x.control)).size, 16)
      assert.ok(conditions.every(x => x.budgetPerArm === 3 && x.target !== x.demonstrator && !byId.get(x.id).holdout))
    }
  })
}

function wav(label) {
  const bytes = Buffer.from('524946462600000057415645666d74201000000001000100803e0000007d00000200100064617461020000000000', 'hex')
  bytes.writeInt16LE(label.charCodeAt(0), 44)
  return bytes
}

const row = { id: 'RU03', a: 'a.wav', b: 'b.wav', demo: 'demo.wav', independent: 'i.wav', consent: true }
const input = { fluent: 'Русский', lang: 'ru', question: 'manner', seed: 92,
  pairs: [{ ...row, repeat: true }, row, row, row, { ...row, natural: true }] }

test('blind packets: seeded, no leaks, no tags, no silent replacement of missing data', () => {
  const { listener, key } = packet(input, wav)
  assert.deepEqual(listener, packet(input, wav).listener)
  assert.notDeepEqual(listener, packet({ ...input, seed: 94 }, wav).listener)
  assert.doesNotMatch(JSON.stringify(listener), /RU03|\.wav|вернусь|seed|natural|identity|repeat/)
  assert.deepEqual(Object.keys(listener), ['question', 'tasks'])
  assert.equal(listener.tasks.length, 6)
  for (const task of listener.tasks) {
    assert.deepEqual(Object.keys(task), ['code', 'left', 'right', 'context'])
    const pair = key.pairs.find(x => x.code === task.code)
    assert.deepEqual(Buffer.from(task.left, 'base64'), wav(row[pair.left]))
    assert.deepEqual(Buffer.from(task.context, 'base64'), wav(row.demo))
  }
  assert.throws(() => packet({ ...input, fluent: 'other' }, wav))
  assert.throws(() => packet(input, () => Buffer.concat([wav('x'), Buffer.from('tags')])))
  assert.throws(() => packet({ ...input, pairs: [{ ...row, consent: false }] }, wav))
  assert.throws(() => packet({ ...input, pairs: [row, { ...row, consent: undefined }] }, wav))
  assert.throws(() => packet({ ...input, question: 'identity' }, () => wav('x')))
  assert.throws(() => packet({ ...input, question: 'identity', pairs: [{ ...row, independent: undefined }] }, wav))
  assert.throws(() => packet({ ...input, question: ['words'] }, wav))
  assert.ok(packet({ ...input, question: 'words' }, wav).listener.tasks.every(t => !t.context))
  const [first, repeat, second, third, , control] = key.pairs
  const answers = [{ code: first.code, choice: first.left === 'b' ? 'left' : 'right' },
    { code: second.code, choice: 'tie' }, { code: third.code, choice: 'both_bad' },
    { code: repeat.code, choice: 'left' }, { code: control.code, choice: 'right' }]
  const log = journal(JSON.parse(JSON.stringify(key)), answers)
  assert.deepEqual(log.totals, { a: 0, b: 1, tie: 1, both_bad: 1, skip: 1 })
  assert.equal(log.n, 3)
  assert.equal(log.mannerScore, 0.5)
  assert.equal(journal(key, []).mannerScore, null)
  assert.throws(() => journal(key, [...answers, answers[0]]))
  assert.throws(() => journal(key, [{ code: 'unknown', choice: 'tie' }]))
  assert.throws(() => journal(key, [{ code: first.code, choice: ['left', 'right'] }]))
  assert.throws(() => journal({ ...key, pairs: [first, first] }, []))
  assert.throws(() => journal({ ...key, question: 'lexical_tone' }, []))
})

test('reject noncanonical WAV headers, including rate inconsistencies and disguised tags', () => {
  for (const [offset, value] of [
    [0, 0xd2], [4, 35], [8, 0], [12, 0], [16, 18], [20, 3], [22, 2],
    [24, 22050], [28, 16000], [32, 4], [34, 8], [36, 0], [40, 0],
  ]) {
    const bytes = wav('x')
    bytes.writeUInt16LE(value, offset)
    assert.throws(() => packet(input, name => name === row.demo ? bytes : wav(name)), 'offset ' + offset)
  }
  const malformed = wav('x')
  malformed[0] |= 0x80
  assert.throws(() => packet(input, () => malformed))
  malformed[0] = 0x52
  malformed.fill(0, 24, 32)
  assert.throws(() => packet(input, () => malformed))
  for (const size of [44, 45]) {
    const bytes = wav('x').subarray(0, size)
    bytes.writeUInt32LE(size - 8, 4)
    bytes.writeUInt32LE(size - 44, 40)
    assert.throws(() => packet(input, () => bytes))
  }
})

test('non-skip answers require both ratings or both observations for the question', () => {
  for (const question of ['context', 'naturalness', 'words', 'focus']) {
    const { key } = packet({ ...input, question, pairs: [{ ...row, neighbor: 'context.wav' }] }, wav)
    const answer = { code: key.pairs[0].code, choice: 'tie' }
    const ratings = ['context', 'naturalness'].includes(question)
    const fields = ratings ? { leftScore: 1, rightScore: 5 } : { leftText: 'unclear', rightText: 'word' }
    assert.throws(() => journal(key, [answer]))
    assert.throws(() => journal(key, [{ ...answer, ...fields, choice: 'skip' }]))
    assert.throws(() => journal(key, [{ ...answer, ...fields, ...(ratings ? { rightScore: 6 } : { leftText: ' ' }) }]))
    assert.equal(journal(key, [{ ...answer, ...fields }]).n, 1)
  }
})

test('synthetic signals and plan cannot certify audio quality', () => {
  for (const kind of ['noise', 'whisper-proxy']) {
    const samples = signal(kind)
    assert.ok(samples.every(x => Number.isFinite(x) && Math.abs(x) < 1))
    assert.ok(samples.some(x => x !== 0))
    assert.deepEqual(samples, signal(kind))
  }
  for (const route of ['style', 'line', 'VC', 'rank_only']) {
    const manifest = plan(route)
    assert.equal(manifest.checks.length, 47)
    assert.equal(manifest.pilots.length, 2)
    assert.ok(manifest.pilots.every(p => p.audio === 'не проверено' && p.matrix.length === 96))
    assert.ok(manifest.checks.every(x => x.actual === null && x.testedSha === null && x.status === 'not run'))
  }
  assert.throws(() => plan('unknown'))
})

test('WER and CER use pooled denominators per language, route, mode, engine and arm', () => {
  const row = { profile: 'ru-pilot-1', metric: 'WER', engine: 'higgs', route: 'style', mode: 'clone',
    arm: 'C', units: 3, errors: 1, status: 'measured' }
  const [ru, zh, missing] = content([row, { ...row, units: 17, errors: 0 }, { ...row, status: 'rejected' },
    { ...row, profile: 'zh-mandarin-pilot-1', metric: 'CER' }, { ...row, arm: 'A', status: 'missing' }])
  assert.equal(ru.rate, 0.05)
  assert.equal(ru.rejected, 1)
  assert.equal(zh.rate, 1 / 3)
  assert.equal(missing.rate, null)
  assert.equal(missing.missing, 1)
  for (const field of ['engine', 'route', 'mode', 'arm']) {
    assert.equal(content([row, { ...row, [field]: 'different' }]).length, 2)
  }
  assert.throws(() => content([{ ...row, metric: 'CER' }]))
  assert.throws(() => content([{ ...row, units: 0 }]))
  assert.throws(() => content([{ ...row, errors: -1 }]))
})
