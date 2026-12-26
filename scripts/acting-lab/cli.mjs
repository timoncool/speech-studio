import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { packet, journal } from './blind.mjs'
import { content } from './measures.mjs'
import { plan } from './plan.mjs'

function local(file) {
  if (!file?.trim() || /^(?:[\\/]{2}|[a-z][a-z0-9+.-]*:\/\/)/i.test(file)) {
    throw Error('Expected a local path')
  }
  return resolve(file)
}

const read = file => JSON.parse(readFileSync(local(file), 'utf8'))
const json = data => JSON.stringify(data, null, 2) + '\n'
const [, , command, ...args] = process.argv
const [input, output] = args
if (command === 'content' && args.length === 1) {
  process.stdout.write(json(content(read(input))))
} else if (command === 'plan' && args.length <= 1) {
  process.stdout.write(json(plan(input ?? 'style')))
} else if (command === 'packet' && args.length === 2) {
  const directory = local(output)
  const data = packet(read(input), path => readFileSync(local(path)))
  mkdirSync(directory, { mode: 0o700 })
  for (const name of ['key', 'listener']) {
    writeFileSync(join(directory, name + '.json'), json(data[name]), { mode: 0o600, flag: 'wx' })
  }
} else if (command === 'journal' && args.length === 2) {
  process.stdout.write(json(journal(read(input), read(output))))
} else {
  throw Error('content rows.json | plan [style|line|VC|rank_only] | packet manifest.json new-dir | journal key.json answers.json')
}
