import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { describe, expect, it } from 'vitest'
import type {
  BlockBinding, LineReviewOutcome, LineReviewReceipt, Performance,
} from '../src/lib/performance/types'

function read<T>(name: string): T {
  return JSON.parse(readFileSync(resolve('..', 'contracts', 'performance-v1', name), 'utf8'))
}

const example = read<Performance>('example.json')
const binding: BlockBinding = {
  schema: 1, blockId: 'b17', mode: 'explicit', styleRev: 'contained@3', intensity: 0.65,
  intent: 'сдержать обиду', focus: [{ from: 5, to: 11, expected: 'сказал' }],
  pauses: [{ after: 12, ms: 240 }], sample: { id: 'demo-17', purpose: 'line' }, locks: ['voice', 'words', 'focus'],
}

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
