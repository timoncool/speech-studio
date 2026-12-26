import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { describe, expect, it, vi } from 'vitest'
import { fromSelection, toSelection } from '../src/lib/performance/ranges'
import { readingSelection } from '../src/lib/performance/readingRanges'
import { textareaText } from '../src/lib/textareaSource'
import type {
  BlockBinding, Focus, LineReviewOutcome, LineReviewReceipt, MapStep, Performance, Segment,
} from '../src/lib/performance/types'

vi.mock('../src/lib/api', () => ({}))

function read<T>(name: string): T {
  return JSON.parse(readFileSync(resolve('..', 'contracts', 'performance-v1', name), 'utf8'))
}

const example = read<Performance>('example.json')
const binding: BlockBinding = {
  schema: 1, blockId: 'b17', mode: 'explicit', styleRev: 'contained@3', intensity: 0.65,
  intent: 'сдержать обиду', focus: [{ from: 5, to: 11, expected: 'сказал' }],
  pauses: [{ after: 12, ms: 240 }], sample: { id: 'demo-17', purpose: 'line' }, locks: ['voice', 'words', 'focus'],
}

type Span = MapStep['src']
type ActingCase = {
  id: string
  text: string
  holdout?: boolean
} & ({ range: Span, focus: string } | { range: null, focus: null })

type Alignment = {
  case_id: string
  normalized: string
  stressed: string
} & (
  | { expected: 'project', normalized_range: Span, stressed_range: Span }
  | { expected: 'blocked_422', normalized_range: null, stressed_range: null, atomic_source: Span }
)

function acting<T>(file: string): T {
  return JSON.parse(readFileSync(resolve('..', 'crates', 'speech-server', 'data', 'acting', file), 'utf8'))
}

const registry = acting<{
  corpora: { id: string, lang: string, profile: string, file: string }[]
  language_checks: {
    id: string, text: string, invalidRange: Span, speechLang: string,
    segments: { range: Span, expected: string, textLang: string, speechLang: string }[]
  }[]
}>('speech-studio-acting-corpora.json')

function roundTrip(text: string, [from, to]: Span, expected: string): Focus {
  const focus: Focus = { from, to, expected }
  const [start, end] = toSelection(text, focus)
  expect(fromSelection(text, start, end)).toEqual(focus)
  const value = textareaText(text)
  const domStart = textareaText(text.slice(0, start)).length
  const domEnd = textareaText(text.slice(0, end)).length
  expect(readingSelection(text, value, domStart, domEnd)).toEqual(focus)
  return focus
}

describe('registered acting readings and performance ranges', () => {
  const targets: Record<string, [normalized: string, stressed: string, engine: string, range: Span]> = {
    RU07: ['пятнадцать тридцать', 'пятн+адцать тр+идцать', 'пятн+адцать тр+идцать, а не в пятн+адцать н+оль н+оль.', [0, 21]],
    RU18: ['вернулся', 'верн+улся', 'он откр+ыл зам+ок и верн+улся.', [20, 29]],
    RU19: ['сказал', 'сказ+ал', 'Она сказ+ала, а он сказ+ал.', [19, 26]],
    RU20: ['всё', 'всё', 'всё прочёл и всё п+онял.', [13, 16]],
    ZH02: ['明天', '明天', '明天回来。', [0, 2]],
    ZH07: ['十五点三十分', '十五点三十分', '十五点三十分，不是十五点整。', [0, 6]],
    ZH08: ['等等', '等等', '再等等。', [1, 3]],
    ZH14: ['明天', '明天', '明天走。', [0, 2]],
  }

  it('registers both pilot languages', () => {
    expect(registry.corpora.map(entry => entry.lang).sort()).toEqual(['ru', 'zh'])
  })

  for (const entry of registry.corpora) {
    const corpus = acting<{
      corpus: string, profile: string, lang: string, offsets: string,
      cases: ActingCase[], alignment_checks: Alignment[],
      reference_checks: { second_stage: { anchor_candidate: string, held_out: string } },
    }>(entry.file)
    const ru = entry.lang === 'ru'
    const practice = corpus.cases.filter(item => !item.holdout)
    const holdout = corpus.cases.filter(item => item.holdout)

    it(entry.lang + ' keeps practice, holdout and reference selection distinct', () => {
      expect(corpus).toMatchObject({
        corpus: entry.id, profile: entry.profile, lang: entry.lang, offsets: 'Unicode scalar, zero-based, half-open',
      })
      expect(practice).toHaveLength(ru ? 24 : 32)
      expect(holdout.map(item => item.id)).toEqual(ru ? [] : ['ZHA01', 'ZHA02', 'ZHA03', 'ZHA04'])
      expect(corpus.reference_checks.second_stage).toMatchObject(ru
        ? { anchor_candidate: 'RU21', held_out: 'RU22' }
        : { anchor_candidate: 'ZH17', held_out: 'ZH18' })
      for (const item of [...practice, ...holdout]) {
        if (item.range === null) {
          expect(item.focus).toBeNull()
        } else {
          roundTrip(item.text, item.range, item.focus)
        }
      }
    })

    it(entry.lang + ' distinguishes whole projections from partial time selections', () => {
      const projected: string[] = []
      const blocked: string[] = []
      for (const check of corpus.alignment_checks) {
        const item = practice.find(row => row.id === check.case_id)!
        expect(item.id).not.toBe(corpus.reference_checks.second_stage.held_out)
        const source = roundTrip(item.text, item.range!, item.focus!)
        if (check.expected === 'blocked_422') {
          blocked.push(item.id)
          expect(check.normalized_range).toBeNull()
          expect(check.stressed_range).toBeNull()
          const whole = roundTrip(item.text, check.atomic_source, '15:30')
          expect(source.from).toBeGreaterThanOrEqual(whole.from)
          expect(source.to).toBeLessThanOrEqual(whole.to)
          expect(source.expected).toBe(['RU23', 'ZH16'].includes(item.id) ? '30' : '15')
          continue
        }
        expect(check.expected).toBe('project')
        projected.push(item.id)
        const [normalized, stressed, engine, range] = targets[item.id]
        roundTrip(check.normalized, check.normalized_range, normalized)
        roundTrip(check.stressed, check.stressed_range, stressed)
        expect(check.stressed.endsWith(engine)).toBe(true)
        roundTrip(engine, range, stressed)
        if (item.id === 'RU19' || item.id === 'ZH14') {
          const dom: Span = ru ? [32, 38] : [9, 11]
          expect(readingSelection(item.text, textareaText(item.text), ...dom)).toEqual(source)
          expect(toSelection(item.text, source)).toEqual(ru ? [33, 39] : [10, 12])
        }
        if (item.id === 'RU20') {
          expect(() => toSelection(check.normalized, source)).toThrow('stale_source')
        }
      }
      expect(projected.sort()).toEqual(ru ? ['RU07', 'RU18', 'RU19', 'RU20'] : ['ZH02', 'ZH07', 'ZH08', 'ZH14'])
      expect(blocked.sort()).toEqual(ru ? ['RU23', 'RU24'] : ['ZH15', 'ZH16'])
    })
  }

  it('binds the mixed reading to the selected segment rather than the block language', () => {
    const mixed = registry.language_checks.find(check => check.id === 'mixed')!
    const [part] = mixed.segments
    const focus = roundTrip(mixed.text, part.range, part.expected)
    const plan = example.plans![0].snapshot.languagePlan
    const segment: Segment = {
      ...focus,
      textLang: { selected: part.textLang, effective: part.textLang, source: 'segment' },
      speechLang: { selected: part.speechLang, effective: part.speechLang, source: 'segment' },
      profile: { ...plan.profile, id: registry.corpora.find(entry => entry.lang === part.speechLang)!.profile },
    }
    expect(plan.speechLang.effective).toBe(mixed.speechLang)
    expect(segment).toMatchObject({
      from: 11, to: 15, expected: '明天回来', textLang: { effective: 'zh-Hans' }, speechLang: { effective: 'zh' },
    })
    expect(toSelection(mixed.text, segment)).toEqual([11, 15])
    expect(() => readingSelection(mixed.text + '!', mixed.text, 11, 15)).toThrow('stale_source')
  })

  it('rejects split graphemes, malformed UTF-16, stale witnesses and invalid bounds', () => {
    const cluster = registry.language_checks.find(check => check.id === 'cluster')!
    const focus = roundTrip(cluster.text, [3, 5], 'e\u0301')
    expect(() => fromSelection(cluster.text, ...cluster.invalidRange)).toThrow('ambiguous_range')
    expect(() => readingSelection(cluster.text, cluster.text, ...cluster.invalidRange)).toThrow('ambiguous_range')
    expect(() => toSelection(cluster.text, { ...focus, expected: 'é' })).toThrow('stale_source')
    expect(() => toSelection(cluster.text, { ...focus, to: 6 })).toThrow('invalid_range')
    expect(() => fromSelection(cluster.text, 3, 3)).toThrow('invalid_range')
    expect(() => readingSelection('\uD83D文', '\uD83D文', 1, 2)).toThrow('invalid_scalar')
    expect(() => toSelection(cluster.text, { ...focus, expected: '\uDC00' })).toThrow('invalid_scalar')
    const astral = '\u{1F4D6}文'
    expect(() => readingSelection(astral, astral, 1, 3)).toThrow('ambiguous_range')
  })
})

describe('performance v1 wire contract', () => {
  it('reads the same binding, reference and seed as Rust', () => {
    expect(example.bindings).toEqual([binding])
    const plan = example.plans![0]
    expect(plan.referencePolicy?.effective).toBe('x_vector_only')
    expect(plan.referencePolicy).not.toHaveProperty('transcriptHash')
    expect(plan.snapshot.languagePlan.voiceRefLang?.effective).toBe('zh-Hans')
    expect(plan.snapshot.languagePlan.speechLang.effective).toBe('ru')
    expect(example.takes![0].seed).toBe('18446744073709551615')
    expect(example.styles![0].features.pace.low).toBe(0)
    expect(JSON.parse(JSON.stringify(example))).toStrictEqual(example)
  })

  it('binds all three identity maps and the selected scalar range to the exact reading', () => {
    const text = example.samples![0].transcript!.text
    const scalars = Array.from(text)
    const { from, to, expected } = binding.focus![0]
    expect(scalars.slice(from, to).join('')).toBe(expected)
    const digest = createHash('sha256').update(text, 'utf8').digest('hex')
    const plan = example.plans![0]
    expect(plan.snapshot.reading.selected.digest).toBe(digest)
    const { sn, nu, ue } = plan.rangeMap
    for (const map of [sn, nu, ue]) {
      expect(map.srcHash).toBe(digest)
      expect(map.dstHash).toBe(digest)
      expect(map.steps).toEqual([{
        src: [0, scalars.length], dst: [0, scalars.length], kind: 'copy', rule: 'identity',
      }])
    }
  })

  it('keeps the legacy project independent and preserves its nullable fields', () => {
    const legacy = read<Record<string, unknown>>('legacy.json')
    expect(legacy).not.toHaveProperty('performance')
    expect(legacy.book).toBeNull()
    expect(legacy.settings).toMatchObject({ voice: null, params: { seed: 42 } })
    expect(JSON.parse(JSON.stringify(legacy))).toStrictEqual(legacy)
  })

  it('publishes closed objects, exact numeric limits and canonical seed strings', () => {
    const schema = read<{
      $schema: string
      $ref: string
      $defs: Record<string, {
        properties: Record<string, { pattern: string }>
        required: string[]
        additionalProperties: boolean
      }>
    }>('schema.json')
    expect(schema.$schema).toBe('https://json-schema.org/draft/2020-12/schema')
    expect(schema.$ref).toBe('#/$defs/Performance')
    const defs = schema.$defs
    expect(defs.Performance.required).toEqual(['schema'])
    expect(defs.Performance.properties.schema).toEqual({ const: 1 })
    expect(defs.Performance.additionalProperties).toBe(false)
    expect(defs.BlockBinding.properties.intensity).toEqual({ type: 'number', minimum: 0, maximum: 1 })
    expect(defs.BlockBinding.required).not.toContain('intensity')
    expect(defs.BlockBinding.properties.focus).toEqual({ type: 'array', items: { $ref: '#/$defs/Focus' } })
    expect(defs.Focus.required).toEqual(['from', 'to', 'expected'])
    expect(defs.PerformancePlan.properties.rangeMap).toEqual({ $ref: '#/$defs/RangeMap' })
    expect(defs.RangeMap.required).toEqual(['version', 'sn', 'nu', 'ue'])
    for (const stage of ['sn', 'nu', 'ue']) {
      expect(defs.RangeMap.properties[stage]).toEqual({ $ref: '#/$defs/TextMap' })
    }
    expect(defs.TextMap.properties.steps).toEqual({ type: 'array', items: { $ref: '#/$defs/MapStep' } })
    for (const field of ['src', 'dst', 'owner']) {
      expect(defs.MapStep.properties[field]).toMatchObject({ type: 'array', minItems: 2, maxItems: 2 })
    }
    expect(defs.JobSnapshot.properties.revision).toEqual({
      type: 'integer', minimum: 0, maximum: Number.MAX_SAFE_INTEGER,
    })
    const seed = new RegExp(defs.TakePerformance.properties.seed.pattern)
    for (const valid of ['0', '42', '9999999999999999999', '18446744073709551614', '18446744073709551615']) {
      expect(seed.test(valid)).toBe(true)
    }
    for (const invalid of ['-1', '01', '+2', '1.5', '18446744073709551616', '20000000000000000000']) {
      expect(seed.test(invalid)).toBe(false)
    }
  })

  it('shares typed scene transition details while old transition IDs remain independent', () => {
    const scene = example.scenes![0]
    const [detail] = scene.transitionDetails!
    expect(detail).toEqual({
      id: 'change-1', blockId: 'b17', steps: 3, untilBlock: 'b19', action: 'hide', strength: 0.65, addressee: 'b',
    })
    expect(scene.transitions).toEqual([detail.id, 'old-transition'])
    const legacy: typeof scene = { ...scene }
    delete legacy.transitionDetails
    expect(JSON.parse(JSON.stringify(legacy))).not.toHaveProperty('transitionDetails')
    const explicitUnknown: typeof detail = { ...detail, action: 'unknown' }
    expect(JSON.parse(JSON.stringify(explicitUnknown)).action).toBe('unknown')
  })

  it('reads the line review observation without treating it as permission', () => {
    const receipt = read<LineReviewReceipt>('line-review-example.json')
    const outcome: LineReviewOutcome = { schema: 1, status: 'lexical_mismatch' }
    expect(receipt.context.audio).toMatchObject({ from: 320, to: 20000, sampleRate: 16000 })
    expect(receipt.anchors).toEqual([{ after: 4, frame: 5000 }])
    expect(receipt.units[1]).toEqual({ source: [2, 4], transcript: [2, 4], frames: [3000, 4800], speechLang: 'ru' })
    expect(outcome.status).not.toBe('stale')
    expect(JSON.parse(JSON.stringify(receipt))).toStrictEqual(receipt)
  })
})
