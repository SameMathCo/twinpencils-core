import test from 'node:test'
import assert from 'node:assert/strict'
import * as t from '@samemathco/twinpencils-core'
await t.init()
for (const amount of [10000,20000]) for (const startingBalanceCents of [-5000,0,5000])
test('Escrow lowestProjectedBalanceCents, '+amount+' / '+startingBalanceCents,()=>{
  const disbursements=Array.from({length:12},(_,i)=>({month:i+1,amountCents:amount}))
  const s=t.analyzeRespaEscrow({startingBalanceCents,disbursements})
  const ends=s.months.map(m=>m.endingBalanceCents)
  assert.deepEqual(ends,Array(12).fill(startingBalanceCents))
  assert.equal(s.deficiencyCents,Math.max(0,-startingBalanceCents))
  assert.equal(s.lowestProjectedBalanceCents,Math.min(...ends))
})
