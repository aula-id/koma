import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { test } from 'node:test';
import { SdkError } from '../dist/index.js';
import { client } from './support.mjs';

// The unreleased /ultra methods exist only when the peer has the dev gate (the fake reads KOMA_FAKE_ULTRA=1).
const on = () => client('room', { env: { KOMA_FAKE_ULTRA: '1' } });
const off = () => client('room', { env: { KOMA_FAKE_ULTRA: '' } });
const uuid5 = (ns, name) => {
  const h = createHash('sha1').update(Buffer.from(ns.replaceAll('-', ''), 'hex')).update(name).digest();
  h[6] = (h[6] & 0x0f) | 0x50; h[8] = (h[8] & 0x3f) | 0x80;
  return h.subarray(0, 16).toString('hex');
};
const OID = '6ba7b812-9dad-11d1-80b4-00c04fd430c8';

test('without the gate nothing new exists and rows carry no preset', async () => {
  const c = off();
  try {
    const host = c.host();
    assert.ok((await host.listRooms()).rooms.every(r => r.preset === undefined));
    await assert.rejects(host.retireRoom({ parent_session_id: 'sess-coding-a' }), e => e instanceof SdkError);
    await assert.rejects(c.roomOpen({ parent_session_id: 'sess-coding-a', preset: 'casual' }), e => e instanceof SdkError);
    const room = await c.roomOpen({ parent_session_id: 'sess-coding-a' });
    await assert.rejects(room.checklist(), e => e instanceof SdkError);
    await room.close();
  } finally { await c.close(); }
});

test('a bad preset never leaves the client', async () => {
  const c = on();
  try {
    await assert.rejects(c.roomOpen({ parent_session_id: 'sess-coding-a', preset: 'nope' }), e => e.code === 'invalid_input');
    await assert.rejects(c.host().retireRoom({ parent_session_id: 'sess-coding-a', next_preset: 'nope' }), e => e.code === 'invalid_input');
  } finally { await c.close(); }
});

test('open names the preset, the checklist and target work, and retire deletes the room', async () => {
  const c = on();
  try {
    const room = await c.roomOpen({ parent_session_id: 'sess-coding-a', preset: 'casual' });
    assert.equal(room.sessionId, uuid5(OID, 'ultra:casual:sess-coding-a'));
    assert.equal(room.attachResult.room.preset, 'casual');
    assert.deepEqual((await room.checklist()).slots, []);
    await assert.rejects(room.setTarget({ target: { kind: 'branch', name: 'main' } }), e => e instanceof SdkError && e.reason === 'target_refused');
    const done = await room.setTarget({ target: { kind: 'branch', name: 'feat/login' } });
    assert.deepEqual(done.slots[0].value, { kind: 'branch', name: 'feat/login' });
    const gone = await room.retireRoom({ parent_session_id: 'sess-coding-a', next_preset: 'security' });
    assert.deepEqual([gone.retired, gone.preset, gone.next_preset], [true, 'casual', 'security']);
    await assert.rejects(room.retireRoom({ parent_session_id: 'sess-coding-a' }), e => e.reason === 'not_found');
    await room.close();
  } finally { await c.close(); }
});

test('budget proposals are written only after a yes', async () => {
  const c = on();
  try {
    const room = await c.roomOpen({ parent_session_id: 'sess-coding-a', preset: 'casual' });
    assert.deepEqual((await room.budget()).all, {});
    await assert.rejects(room.budgetGoal({ delta: 5 }), e => e instanceof SdkError && e.reason === 'proposal_refused');
    const hard = [{ kind: 'all', field: 'hard', value: 40 }];
    const proposal = await room.budgetPropose({ edits: hard });
    assert.deepEqual([proposal.what, proposal.draft], ['budget', { edits: hard }]);
    assert.equal((await room.decide({ id: proposal.id, yes: false, base_revision: proposal.base_revision })).outcome, 'discarded');
    assert.deepEqual((await room.budget()).all, {}, 'a no writes nothing');
    const again = await room.budgetPropose({ edits: hard });
    assert.equal((await room.decide({ id: again.id, yes: true, base_revision: again.base_revision })).outcome, 'saved');
    const view = await room.budget();
    assert.deepEqual([view.all, view.revision], [{ hard: 40 }, 'rev-2']);
    assert.equal((await room.decide({ id: again.id, yes: true, base_revision: again.base_revision })).outcome, 'expired');
    const raise = await room.budgetGoal({ delta: 5 });
    assert.equal(raise.what, 'goal_budget');
    assert.equal((await room.decide({ id: raise.id, yes: true, base_revision: raise.base_revision })).outcome, 'saved');
    await assert.rejects(room.budgetPropose({ edits: [{ kind: 'live', value: 17 }] }), e => e.reason === 'proposal_refused');
    await assert.rejects(room.budgetPropose({ edits: [] }), e => e.code === 'invalid_input');
    await assert.rejects(room.budgetGoal({ delta: 0 }), e => e.code === 'invalid_input');
    await assert.rejects(room.decide({ id: 'p-1', yes: 'yes', base_revision: 'rev-1' }), e => e.code === 'invalid_input');
    await room.close();
  } finally { await c.close(); }
});

test('without the gate the budget methods do not exist', async () => {
  const c = off();
  try {
    const room = await c.roomOpen({ parent_session_id: 'sess-coding-a' });
    await assert.rejects(room.budget(), e => e instanceof SdkError);
    await assert.rejects(room.decide({ id: 'p-1', yes: false, base_revision: 'rev-1' }), e => e instanceof SdkError);
    await room.close();
  } finally { await c.close(); }
});
