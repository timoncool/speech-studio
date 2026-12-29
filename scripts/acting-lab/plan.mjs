import assert from 'node:assert/strict'
import { byId, cards, corpora, focuses, integration, projects, sameScript, scene } from './fixtures.mjs'

export function referencePlan(c) {
  const ref = c.reference_checks
  if (!ref) return []
  const { anchor_candidate, held_out } = ref.second_stage
  return ref.engines.flatMap(engine => {
    assert.ok(engine !== 'qwen3-tts-ru' || c.lang === 'ru')
    const shared = { engine, profile: c.profile, lang: c.lang, voiceKind: ref.voice_kind }
    const pairs = [ref.ref_lang, ref.same_language_control].flatMap(refLang =>
      ref.case_ids.map(id => ({
        ...shared, id, refLang, text: byId.get(id).text, neutral: true,
        stage: refLang === c.lang ? 'same-language' : 'cross-language',
        fixed: ref.constant, branches: ref.pairs, ratings: ref.ratings,
      })))
    return [...pairs, { ...shared, stage: 'new-anchor', anchor: anchor_candidate,
      id: held_out, text: byId.get(held_out).text, status: 'skipped: no approved anchor' }]
  })
}

export function verifyPair(plan, context, vector) {
  assert.ok(plan.branches)
  assert.equal(plan.voiceKind, 'clone')
  for (const field of plan.fixed) {
    assert.notEqual(context[field], undefined, field)
    assert.notEqual(context[field], null, field)
    assert.deepEqual(context[field], vector[field], field)
  }
  for (const [index, receipt] of [context, vector].entries()) {
    for (const field of ['engine', 'lang', 'text', 'refLang', 'profile', 'voiceKind']) {
      assert.equal(receipt[field], plan[field], field)
    }
    assert.equal(receipt.requested, plan.branches[index].requested)
    assert.equal(receipt.effective, receipt.requested)
    assert.equal(receipt.neutral, true)
  }
  assert.ok(typeof context.wav_hash === 'string' && context.wav_hash.trim())
  assert.ok(Array.isArray(context.sample_range) && context.sample_range.length === 2)
  const [start, end] = context.sample_range
  assert.ok(Number.isSafeInteger(start) && Number.isSafeInteger(end) && start >= 0 && end > start)
  assert.ok(typeof context.exactTranscript === 'string' && context.exactTranscript.trim())
  assert.equal(context.reference_text, context.exactTranscript)
  assert.ok(!('x_vector_only_mode' in context))
  assert.equal(vector.x_vector_only_mode, true)
  assert.ok(!('reference_text' in vector) || vector.reference_text === null)
}

export function approveAnchor(plan, approval) {
  assert.equal(plan.stage, 'new-anchor')
  assert.equal(approval.caseId, plan.anchor)
  assert.equal(approval.lang, plan.lang)
  assert.equal(approval.accepted, true)
  for (const field of ['transcript', 'origin', 'hash', 'independentReference']) {
    assert.ok(typeof approval[field] === 'string' && approval[field].trim(), field)
  }
  assert.notEqual(approval.independentReference, approval.hash)
  assert.equal(approval.sourceIsAnchor, false)
  assert.equal(approval.heldOutHeard, false)
  return { ...plan, approval: structuredClone(approval), status: 'ready' }
}

export function matrix(lang, route, corpus) {
  const pilot = corpora.find(item => item.c.lang === lang && (corpus === undefined || item.c.corpus === corpus))
  assert.ok(pilot, 'unknown corpus or language')
  assert.ok(['style', 'line', 'VC', 'rank_only'].includes(route))
  const { c, entry } = pilot
  const texts = c.corpus === 'ru_acting' ? ['RU03', 'RU06', 'RU10', 'RU12'] : ['ZH01', 'ZH04', 'ZH08', 'ZH10']
  const rows = []
  for (const target of [1, 2])
    for (const demonstrator of [3, 4])
      for (const style of ['calm', 'contained', 'relieved'])
        for (const id of texts)
          for (const seed of [907, 1627]) {
            const control = [lang, target, id, seed].join('-')
            rows.push({ route, profile: c.profile, metric: entry.metric, target, demonstrator, style,
              id, seed, control, budgetPerArm: 3, comparisons: route === 'rank_only' ? ['D/A']
                : route === 'VC' ? ['E/D'] : ['B/A', 'C/B', 'D/C'] })
          }
  return rows
}

export const drama = {
  context: 'Я дал тебе слово.', target: 'RU03', maxRenders: 3,
  renders: [
    { id: 'plain', match_previous: false, directed: false, source: 'library' },
    { id: 'matched', match_previous: true, directed: false, source: 'neighbor' },
    { id: 'directed', match_previous: true, directed: true, source: 'neighbor' },
  ],
  comparisons: [
    { left: 'plain', right: 'matched', effect: 'reference-change' },
    { left: 'matched', right: 'directed', effect: 'delivery', fixed: ['sourceHash', 'voice', 'seed', 'text', 'engine'] },
  ],
}

export function plan(route) {
  return {
    route, baseline: integration.baseline, setup: integration.setup, candidate: integration.candidate,
    projects, scene, sameScript, cards, focuses, drama,
    checks: integration.cases.map(row => ({ ...row,
      actual: null, testedSha: null, test: null, count: 0, neighbors: null,
      source: null, matched_rate: null, qc: null, canAccept: null, status: 'not run' })),
    pilots: corpora.map(({ entry, c }) => ({
      entry, references: referencePlan(c), matrix: matrix(c.lang, route, c.corpus),
      higgs: { base: c.continuation_base, checks: c.continuation_checks },
      measures: { content: entry.metric, identity: null, manner: null, timing: null, continuity: null },
      audio: 'не проверено', advantage: 'не доказано',
    })),
  }
}
