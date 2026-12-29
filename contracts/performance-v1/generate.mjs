// Build-time only. See README.md for the V1 wire contract and attribution.
import { execFileSync } from 'node:child_process'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname } from 'node:path'

const args = process.argv.slice(2)
const check = args.length === 1 && args[0] === '--check'
if (args.length && !check) throw new Error('Usage: node contracts/performance-v1/generate.mjs [--check]')

const enums = {
  Purpose: 'style line',
  Mode: 'inherit explicit off',
  Origin: 'measured user proposed',
  Storage: 'session project parameters',
  Availability: 'available deleted detached expired',
  Route: 'tts_style tts_line voice_conversion',
  LineReviewStatus: 'confirmed lexical_mismatch ambiguous_alignment pronunciation_required unavailable stale',
  Requested: 'auto in_context x_vector_only',
  Effective: 'in_context x_vector_only',
  VoiceKind: 'clone preset voice_design',
  Source: 'match_previous own_ref continuation library',
  MapKind: 'copy replace insert delete',
  LanguageSource: 'segment block character project auto legacy unknown',
  LinkMode: 'off explicit live automatic',
  Qc: 'pending passed failed unavailable',
  ComparisonMode: 'line neighbors',
  SceneAction: 'hide persuade interrupt ask exclaim unknown',
  Selection: 'listen_only use_first compare approve',
  Reason: 'missing_source stale_source missing_voice missing_translation missing_consent missing_text wrong_language ambiguous_language ambiguous_range missing_model missing_profile unsupported_mode incompatible_recipe changed_neighbor protected_block manual_conflict failed_qc unavailable_handler',
}

// ? = omitted, never null. [] is ordered; {} is keyed by stable ID.
const objects = {
  Feature: 'low:number high:number confidence:unit origin:Origin observations:string[]',
  Calibration: 'voiceFingerprint:hash speechLang:string profile:string features:Feature{}',
  CharacterProfile: 'id:string speaker:string traits:string[] defaultStyleRev?:string moods:string{} locks:string[] speechLang?:string overrides:string{} calibrations:Calibration[]',
  StyleRevision: 'id:string rev:positive name:string sampleLang:string purpose:Purpose features:Feature{} analyzerVersion:string',
  AudioSlice: 'hash:hash format:string from:uint to:positive sampleRate:positive',
  AudioSegment: 'from:uint to:positive sampleLang:string confirmed:bool',
  TextRevision: 'id:string rev:positive digest:hash',
  Transcript: 'text:string rev:positive confirmed:bool',
  PerformanceSample: 'id:string rev:positive purpose:Purpose assetId?:string audio:AudioSlice sampleLang:string segments:AudioSegment[] transcript?:Transcript quality:string[] storage:Storage consent:bool availability:Availability reading?:TextRevision',
  StateChange: 'blockId:string characterId:string moodId?:string reset:bool origin:Origin',
  SceneTransition: 'id:string blockId:string steps:positive untilBlock?:string action:SceneAction strength:unit addressee?:string',
  ScenePlan: 'id:string chapter:string firstBlock:string lastBlock:string participants:string[] addressees:string[] intent:string changes:StateChange[] tempoMarks:string[] transitions:string[] transitionDetails?:SceneTransition[] reset:bool origin:Origin',
  Language: 'selected:string effective:string source:LanguageSource engineCode?:string pronunciation?:string',
  ReadingProfile: 'id:string version:string rules:string[] segmenter:string alignmentUnit:string metricUnit:string pronunciation:string[]',
  Segment: 'from:uint to:positive expected:string textLang:Language speechLang:Language profile:ReadingProfile',
  LanguagePlan: 'sourceLang:Language textLang:Language speechLang:Language voiceRefLang?:Language sampleLang?:Language directionLang?:Language profile:ReadingProfile segments:Segment[]',
  Reading: 'original:TextRevision selected:TextRevision approved:bool requiresTranslation:bool preparedDigest:hash',
  Focus: 'from:uint to:positive expected:string',
  Pause: 'after:uint ms:uint',
  SampleRef: 'id:string purpose:Purpose',
  BlockBinding: 'schema:version blockId:string mode:Mode styleRev?:string intensity?:unit intent?:string axes?:number{} locks?:string[] focus?:Focus[] pauses?:Pause[] sample?:SampleRef languagePlan?:LanguagePlan reading?:Reading referenceMode?:Requested',
  MapStep: 'src:pair dst:pair kind:MapKind rule:string group?:string owner?:pair',
  TextMap: 'srcHash:hash dstHash:hash steps:MapStep[]',
  RangeMap: 'version:string sn:TextMap nu:TextMap ue:TextMap',
  LineReviewContext: 'projectId:string blockId:string sampleId:string sampleRev:positive audio:AudioSlice transcriptRev:positive transcriptDigest:hash original:TextRevision selected:TextRevision preparedDigest:hash languagePlanDigest:hash languagePlanRev:revision',
  LineLexicalUnit: 'source:pair transcript:pair frames:pair speechLang:string',
  LineAnchor: 'after:positive frame:positive',
  LineReviewReceipt: 'schema:version context:LineReviewContext units:LineLexicalUnit[] pronunciationConfirmed:bool anchors:LineAnchor[]',
  LineReviewOutcome: 'schema:version status:LineReviewStatus',
  ReferencePolicy: 'requested:Requested effective:Effective source:Source audio:AudioSlice voiceRefLang:string speechLang:string transcriptHash?:hash',
  MatchPrevious: 'block:string take:positive',
  FrozenTake: 'block:string take:positive audio:AudioSlice recipeHash:hash voiceFingerprint:hash speechLang:string profile:string characterId:string sceneId?:string moodId?:string styleRev?:string',
  TransitionSnapshot: 'mode:LinkMode source:Source previous?:FrozenTake styleSource?:string unavailable?:Reason',
  SelectionSnapshot: 'active?:positive approved?:positive pinned?:positive review?:string trimHash:hash qcHash:hash cueHash:hash',
  JobSnapshot: 'projectId:string revision:revision blockId:string reading:Reading languagePlan:LanguagePlan dictionaryHash:hash settingsHash:hash voiceFingerprint:hash references:hash[] selected:SelectionSnapshot neighborsHash:hash transition:TransitionSnapshot referenceMode:Requested mapVersion:string originalKey:string proposedKey:string',
  Conversion: 'sampleId:string sampleRev:positive input:AudioSlice target:AudioSlice voiceRev:positive consent:bool storage:Storage fullLine:bool transcriptConfirmed:bool graphVersion:string preparationVersion:string postprocessVersion:string',
  PerformancePlan: 'schema:version id:string route:Route snapshot:JobSnapshot engine:string voiceId:string voiceKind:VoiceKind adapterVersion:string referencePolicy?:ReferencePolicy rangeMap:RangeMap sample?:SampleRef conversion?:Conversion commands:string[] targets:number{} constraints:string[] losses:string[] provenance:string{}',
  Fit: 'beforeMs?:positive multiplier?:number afterMs:positive unavailable?:Reason',
  TakePerformance: 'blockId:string take:positive planId:string recipeHash:hash seed?:seed renderKey:string targetKey:string alignmentId?:string evaluatorVersion:string before:number{} after:number{} fit?:Fit reasons:string[] qc:Qc reproducible:bool',
  Performance: 'schema:version characters?:CharacterProfile[] styles?:StyleRevision[] samples?:PerformanceSample[] scenes?:ScenePlan[] bindings?:BlockBinding[] plans?:PerformancePlan[] takes?:TakePerformance[]',
  PackageReview: 'dependencies:string[] conflicts:string[] unavailable:Reason[] includeSamples:string[] preserveRecipe:bool',
  Failure: 'schema:version status:status reason:Reason blockId?:string range?:pair',
  CandidatePerformance: 'plan_id:string route:Route variant:string seed?:seed budget:positive',
  Candidate: 'request_id:string expected_revision:revision performance:CandidatePerformance match_previous?:MatchPrevious voice?:string rate?:number check?:bool',
  Apply: 'request_id:string expected_revision:revision plan_id:string selected_ids:string[] accepted_losses:string[]',
  Compare: 'plan_id:string candidate_take:positive mode?:ComparisonMode baseline_chapter?:string',
  Accept: 'request_id:string expected_revision:revision plan_id:string candidate_take:positive approved_take?:positive fingerprint?:string mode?:ComparisonMode comparison?:string selection:Selection confirmed:bool',
}

// At maximum width, the first differing digit must be smaller than the u64 limit.
const maxSeed = '18446744073709551615'
const seedForms = ['0', '[1-9][0-9]{0,18}', maxSeed]
for (let i = 1; i < maxSeed.length; i++) {
  const digit = Number(maxSeed[i])
  if (digit > 0) seedForms.push(maxSeed.slice(0, i) + '[0-' + (digit - 1) + '][0-9]{' + (19 - i) + '}')
}
const uint = { type: 'integer', minimum: 0, maximum: 4294967295 }
const primitives = {
  revision: ['u64', 'number', { type: 'integer', minimum: 0, maximum: Number.MAX_SAFE_INTEGER }],
  seed: ['String', 'string', { type: 'string', pattern: '^(' + seedForms.join('|') + ')$', maxLength: 20 }],
  string: ['String', 'string', { type: 'string', minLength: 1, pattern: '\\S' }],
  hash: ['String', 'string', { type: 'string', pattern: '^[0-9a-f]{64}$', maxLength: 64 }],
  bool: ['bool', 'boolean', { type: 'boolean' }],
  number: ['f64', 'number', { type: 'number' }],
  unit: ['f64', 'number', { type: 'number', minimum: 0, maximum: 1 }],
  uint: ['u32', 'number', uint],
  positive: ['u32', 'number', { ...uint, minimum: 1 }],
  version: ['Version', '1', { const: 1 }],
  status: ['Status', '400 | 409 | 422', { enum: [400, 409, 422] }],
  pair: ['[u32; 2]', '[number, number]', { type: 'array', items: uint, minItems: 2, maxItems: 2 }],
}

function resolve(type) {
  if (type.endsWith('[]') || type.endsWith('{}')) {
    const [rust, ts, schema] = resolve(type.slice(0, -2))
    if (type.endsWith('[]')) return ['Vec<' + rust + '>', ts + '[]', { type: 'array', items: schema }]
    return ['BTreeMap<String, ' + rust + '>', 'Record<string, ' + ts + '>', {
      type: 'object', additionalProperties: schema,
    }]
  }
  if (Object.hasOwn(primitives, type)) return primitives[type]
  if (!Object.hasOwn(objects, type) && !Object.hasOwn(enums, type)) throw new Error('Unknown type ' + type)
  return [type, type, { $ref: '#/$defs/' + type }]
}

const header = '// Generated by contracts/performance-v1/generate.mjs.\n'
let rust = header + 'use super::{present, required, Status, Version};\nuse serde::{Deserialize, Serialize};\nuse std::collections::BTreeMap;\n'
let ts = header
const defs = {}
for (const [name, variants] of Object.entries(enums)) {
  const values = variants.split(' ')
  defs[name] = { enum: values }
  ts += 'export type ' + name + ' = ' + values.map(v => "'" + v + "'").join(' | ') + '\n'
  rust += '#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]\n'
  rust += '#[serde(rename_all = "snake_case")]\npub enum ' + name + ' {\n'
  for (const value of values) {
    rust += '    ' + value.replace(/(^|_)(.)/g, (_, prefix, letter) => letter.toUpperCase()) + ',\n'
  }
  rust += '}\n'
}

const checked = new Set(['positive', 'string', 'hash', 'unit', 'revision', 'seed', 'hash[]', 'string[]', 'string{}'])
for (const [name, fields] of Object.entries(objects)) {
  const properties = {}
  const required = []
  ts += '\nexport interface ' + name + ' {\n'
  rust += '#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]\n'
  rust += '#[serde(deny_unknown_fields)]\npub struct ' + name + ' {\n'
  for (const field of fields.split(' ')) {
    const [key, type] = field.split(':')
    const optional = key.endsWith('?')
    const wire = key.replace('?', '')
    const [rustType, tsType, schema] = resolve(type)
    properties[wire] = schema
    if (!optional) required.push(wire)
    const id = wire.replace(/[A-Z]/g, letter => '_' + letter.toLowerCase())
    const attrs = optional ? ['default', 'skip_serializing_if = "Option::is_none"'] : []
    if (checked.has(type)) {
      const method = (optional ? 'present::' : 'required::') + type.replace('[]', '_list').replace('{}', '_map')
      attrs.push('deserialize_with = "' + method + '"')
    } else if (optional) {
      attrs.push('deserialize_with = "present"')
    }
    if (id !== wire) attrs.push('rename = "' + wire + '"')
    if (optional) rust += '    #[serde(\n        ' + attrs.join(',\n        ') + '\n    )]\n'
    else if (attrs.length) rust += '    #[serde(' + attrs.join(', ') + ')]\n'
    rust += '    pub ' + id + ': ' + (optional ? 'Option<' + rustType + '>' : rustType) + ',\n'
    ts += '  ' + key + ': ' + tsType + '\n'
  }
  defs[name] = { type: 'object', additionalProperties: false, required, properties }
  rust += '}\n'
  ts += '}\n'
}

function emit(path, content) {
  if (check) {
    if (readFileSync(path, 'utf8').replaceAll('\r\n', '\n') !== content) throw new Error('Regenerate ' + path)
    return
  }
  mkdirSync(dirname(path), { recursive: true })
  writeFileSync(path, content)
}

const schema = { $schema: 'https://json-schema.org/draft/2020-12/schema', $ref: '#/$defs/Performance', $defs: defs }
const dto = 'crates/speech-server/src/performance/dto.rs'
emit(dto, rust)
const formatArgs = check ? ['--check'] : ['--config', 'newline_style=Unix']
execFileSync('rustfmt', ['--edition', '2021', ...formatArgs, dto], {
  stdio: 'inherit', windowsHide: true,
})
emit('frontend/src/lib/performance/types.ts', ts)
emit('contracts/performance-v1/schema.json', JSON.stringify(schema, null, 2) + '\n')
