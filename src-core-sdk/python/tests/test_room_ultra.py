"""The unreleased /ultra additions: `room.open{preset}`, `room.retire`, `room.checklist`, `room.target.set`.

They exist only when the peer has the dev gate (the fake reads KOMA_FAKE_ULTRA=1). Without it nothing changes.
"""
import os
from pathlib import Path
import sys
import unittest
import uuid
from unittest import mock

from koma_sdk import Client, IncompatibleAdapter, RemoteError

FAKE = Path(__file__).resolve().parents[2] / 'conformance' / 'fake_adapter.py'
PARENT = 'sess-coding-a'


def ultra_id(preset, parent=PARENT):
    return uuid.uuid5(uuid.NAMESPACE_OID, f'ultra:{preset}:{parent}').hex


class UltraOff(unittest.IsolatedAsyncioTestCase):
    def client(self):
        # The adapter starts on the first call, so the environment must hold for the whole test.
        patch = mock.patch.dict(os.environ, {}, clear=False)
        patch.start()
        os.environ.pop('KOMA_FAKE_ULTRA', None)
        self.addCleanup(patch.stop)
        c = Client(sys.executable, adapter_args=(str(FAKE), '--scenario', 'room'), close_timeout=.1)
        self.addAsyncCleanup(c.close)
        return c

    async def test_without_the_gate_nothing_new_exists(self):
        c = self.client()
        host = c.host()
        page = await host.room_list()
        self.assertTrue(all(r.preset is None for r in page.rooms))
        with self.assertRaises(IncompatibleAdapter):
            await host.room_retire(PARENT)
        with self.assertRaises(RemoteError):
            await c.room_open(PARENT, preset='casual')
        room = await c.room_open(PARENT)
        self.assertIsNone(room.attached.room.preset)
        with self.assertRaises(IncompatibleAdapter):
            await room.checklist()
        with self.assertRaises(IncompatibleAdapter):
            await room.budget()
        with self.assertRaises(IncompatibleAdapter):
            await room.decide('p-1', False, 'rev-1')

    async def test_a_bad_preset_never_leaves_the_client(self):
        with self.assertRaises(ValueError):
            await self.client().room_open(PARENT, preset='nope')
        with self.assertRaises(ValueError):
            await self.client().host().room_retire(PARENT, next_preset='nope')


class UltraOn(unittest.IsolatedAsyncioTestCase):
    def client(self):
        patch = mock.patch.dict(os.environ, {'KOMA_FAKE_ULTRA': '1'})
        patch.start()
        self.addCleanup(patch.stop)
        c = Client(sys.executable, adapter_args=(str(FAKE), '--scenario', 'room'), close_timeout=.1)
        self.addAsyncCleanup(c.close)
        return c

    async def test_open_names_the_preset_and_the_room_id_follows_it(self):
        c = self.client()
        room = await c.room_open(PARENT, preset='ultracode')
        self.assertEqual(room.session_id, ultra_id('ultracode'))
        self.assertEqual(room.attached.room.preset, 'ultracode')
        self.assertTrue(room.attached.started)
        await room.close()

    async def test_checklist_and_target_work_on_a_bound_room(self):
        room = await self.client().room_open(PARENT, preset='casual')
        self.assertEqual((await room.checklist()).slots, ())
        with self.assertRaises(RemoteError) as refused:
            await room.target_set('branch', name='main')
        self.assertEqual(refused.exception.reason, 'target_refused')
        done = await room.target_set('branch', name='feat/login')
        self.assertEqual(done.slots[0]['value'], {'kind': 'branch', 'name': 'feat/login'})
        self.assertEqual((await room.checklist()).slots[0]['slot'], 'target_branch')
        with self.assertRaises(ValueError):
            await room.target_set('everywhere')

    async def test_budget_proposals_are_written_only_after_a_yes(self):
        room = await self.client().room_open(PARENT, preset='casual')
        self.assertEqual((await room.budget()).all, {})
        hard = [{'kind': 'all', 'field': 'hard', 'value': 40}]
        with self.assertRaises(RemoteError) as no_limit:
            await room.budget_goal(5)
        self.assertEqual(no_limit.exception.reason, 'proposal_refused')
        proposal = await room.budget_propose(hard)
        self.assertEqual((proposal.what, proposal.draft), ('budget', {'edits': hard}))
        no = await room.decide(proposal, False)
        self.assertEqual(no.outcome, 'discarded')
        self.assertEqual((await room.budget()).all, {}, 'a no writes nothing')
        proposal = await room.budget_propose(hard)
        self.assertEqual((await room.decide(proposal, True)).outcome, 'saved')
        view = await room.budget()
        self.assertEqual((view.all, view.revision), ({'hard': 40}, 'rev-2'))
        self.assertEqual((await room.decide(proposal, True)).outcome, 'expired', 'a proposal answers once')
        raise_ask = await room.budget_goal(5)
        self.assertEqual(raise_ask.what, 'goal_budget')
        self.assertEqual((await room.decide(raise_ask.id, True, raise_ask.base_revision)).outcome, 'saved')
        with self.assertRaises(RemoteError) as refused:
            await room.budget_propose([{'kind': 'live', 'value': 17}])
        self.assertEqual(refused.exception.reason, 'proposal_refused')
        with self.assertRaises(RemoteError) as same:
            await room.budget_propose(hard)
        self.assertEqual(same.exception.reason, 'proposal_refused')

    async def test_bad_budget_params_never_leave_the_client(self):
        room = await self.client().room_open(PARENT, preset='casual')
        for bad in ([], 'all', [{}] * 65):
            with self.assertRaises(ValueError):
                await room.budget_propose(bad)
        with self.assertRaises(ValueError):
            await room.budget_goal(0)
        with self.assertRaises(ValueError):
            await room.decide('p-1', 'yes', 'rev-1')
        with self.assertRaises(ValueError):
            await room.decide('p-1', True)

    async def test_retire_deletes_the_room_and_points_the_chat_at_the_next_preset(self):
        room = await self.client().room_open(PARENT, preset='casual')
        done = await room.room_retire(PARENT, next_preset='security')
        self.assertEqual((done.retired, done.room_session_id, done.preset, done.next_preset),
                         (True, ultra_id('casual'), 'casual', 'security'))
        self.assertFalse(any(r.session_id == ultra_id('casual') for r in (await room.room_list()).rooms))
        with self.assertRaises(RemoteError) as gone:
            await room.room_retire(PARENT)
        self.assertEqual(gone.exception.reason, 'not_found')
