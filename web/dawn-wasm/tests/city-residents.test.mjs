import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHash, randomUUID } from 'node:crypto';
import { advise, consultation, macOrigin, observe } from '../site/city/residents-model.mjs';
import { emptyBook, handoff, invitation, join, leave, readBook, receive, remember, resultFor } from '../site/city/residents-journal.mjs';

const run = randomUUID();
const input = { run, before: 18, bytes: 2359296, unchanged: 8, region: 4, samples: 12 };
const reply = { plan: 3, author: 'resident', finding: 'repeated' };
const save = book => JSON.stringify({ ...book, revision: randomUUID() });
const checkpoint = book => readBook(save(book));
const result = { observationRun: run, run: randomUUID(), before: 20, after: 12,
  pixels: true, adopted: false, plan: 3 };

test('offline replies are single-use, exact and scoped to this survey and roster', async t => {
  const revision = randomUUID();
  const current = {...input, note:'private', model:'private'};
  const ticket = await consultation(current, [{...result,finding:'repeated'}], revision);
  const {schema,input: shared,id,expires} = JSON.parse(ticket.paper);
  assert.equal(schema,'kagiroi.display.v1');
  assert(id !== input.run && !ticket.paper.includes(input.run) && !ticket.paper.includes('private'));
  assert.deepEqual(shared,{samples:12,unchanged:8,region:4,bytes:2359296,before:18,learned:3});
  const reply = 'KGA1-'+createHash('sha256').update(ticket.paper).digest('hex')+'-repeated-3';
  const fresh = await consultation(current,[],revision);
  assert.equal(JSON.parse(fresh.paper).input.learned,0);
  assert.throws(()=>fresh.accept(reply,current,revision));
  assert.throws(()=>ticket.accept(reply,current,randomUUID()));
  assert.throws(()=>ticket.accept(reply,{...current,run:randomUUID()},revision));
  assert.throws(()=>ticket.accept(reply,{...current,unchanged:0},revision));
  for(const text of [null,reply+'\nextra',reply+'0',reply.replace('repeated','other'),reply.slice(0,-1)+'0'])
    assert.throws(()=>ticket.accept(text,current,revision));
  const accepted=ticket.accept(reply+'\n',current,revision);
  assert.equal(accepted.author,'guest');
  assert.equal(accepted.plan,3);
  assert.equal(accepted.finding,'repeated');
  assert.throws(()=>ticket.accept(reply,current,revision));
  const other = 'KGA1-'+createHash('sha256').update(fresh.paper).digest('hex')+'-localized-2';
  const clock=t.mock.method(Date,'now',()=> (expires-901)*1000);
  assert.throws(()=>fresh.accept(other,current,revision));
  clock.mock.mockImplementation(()=>fresh.expires*1000);
  assert.throws(()=>fresh.accept(other,current,revision));
});

test('the model sees aggregate measurements, never the document or a run id', async () => {
  assert.deepEqual(observe({ ...input, text: 'private' }), input);
  // A coarse clock may read zero twice. That is no evidence for or against a plan.
  const still = observe({ ...input, before: 0 });
  assert.equal((await advise('search', still, [{ ...result, finding: 'repeated', before: 0, after: 0 }],
    new AbortController().signal)).plan, 2);
  for (const invalid of [{run:'not a run'}, {samples:0}, {unchanged:13}, {before:Infinity}, {bytes:1.2}])
    assert.throws(() => observe({ ...input, ...invalid }));
  const r = await advise('search', input, [], new AbortController().signal);
  assert.equal(r.plan, 3);
  assert.equal(r.author, 'resident');
  assert.deepEqual(r.messages.map(m => m.name), ['シオ','コハク']);
  assert.equal(JSON.stringify(r).includes(run), false);
  assert(macOrigin(new URL('http://127.0.0.1:8050/')));
  for (const u of ['https://example.org', 'http://127.0.0.1.example:8050/', 'http://localhost:8050/'])
    assert.equal(macOrigin(new URL(u)), false);
});

test('a handoff invalidates old invitations, and a damaged book gives no seat or permission',()=>{
  const book = emptyBook();
  join(book,['shio','kohaku','muse','codex','claude','human']);
  remember(book, input, reply, 'search');
  handoff(book,'muse');
  const raw = invitation(book);
  assert(!raw.includes(run));
  const msg = raw.split('\n').at(-1);
  for (const bad of [msg.slice(0,-1)+',"plan":2}', msg.slice(0,-1)+',"code":"hello"}',
    msg.replace(':3}', ':0}'), msg.replace(':3}', ':true}'), '<b>'+msg+'</b>'])
    assert.throws(() => receive(book,bad));
  receive(book,msg);
  assert.throws(() => receive(book,msg));
  handoff(book,'claude');
  assert.throws(() => receive(book,msg));
  const stale = invitation(book).split('\n').at(-1);
  leave(book,'claude');
  assert.throws(() => receive(book,stale));
  assert.throws(() => handoff(book, 'claude'));
  handoff(book,'human');
  receive(book, invitation(book).split('\n').at(-1));
  remember(book, input, { author:'guest', plan:3 }, 'manual');
  assert.equal(book.pending,null);
  assert(resultFor(book,result));
  // An owner may adopt equal pixels without a saving. The record keeps the times.
  assert(resultFor(structuredClone(book),{...result,run:randomUUID(),after:21,adopted:true}));
  leave(book,'human');
  assert.deepEqual(checkpoint(book).current.members, ['human']);
  assert(!resultFor(book, { ...result,adopted:true }));
  assert.equal(checkpoint(book).seats.human.history[0].kind,'leave');
  {
    const book = emptyBook();
    join(book,['kohaku']);
    for (let i=0;i<40;i++) remember(book, input, reply, 'search');
    assert.equal(checkpoint(book).seats.kohaku.history.length,24);
    for (const bad of [save({...book, credential:'key'}), save({...book, seats:{constructor: {}}}),
      save({...book,pending:{to:'shio',id:randomUUID(),plan:1}}), save({...book,current:{...book.current,plan:7}}),
      'x'.repeat(100001)]) assert.throws(() => readBook(bad));
  }
});
