import assert from 'node:assert/strict';
import test from 'node:test';
import { createHash } from 'node:crypto';
import { checkPacker } from '../site/city/packer.mjs';
import { packerEdition as envelope } from '../site/city/packer-edition.mjs';

test('independent product count, input, parent and executable checks',async()=>{
  for (const edit of [
    d=>d.boots++,d=>d.queued=d.elapsed,d=>d.release_proof=true,d=>d.acceptance_eligible=true,
    d=>d.stages[0].replay=true,d=>d.stages[1].previous=d.stages[0].before,
    d=>d.stages[0].totals[0][1]+=1,d=>d.stages.at(-1).image=d.stages[0].image,
    d=>d.stages.at(-1).program=d.stages[0].program,d=>d.stages[1].diff+='extra',
    d=>d.stages[1].products[0][1]--,d=>d.stages[0].products.pop(),
    d=>d.stages.at(-1).products[2][3]=d.stages[0].products[0][3],
    d=>d.stages[0].products[0][0]='other',d=>d.stages[1].boot=d.stages[0].boot
  ]) {
    const data=JSON.parse(envelope.content);
    edit(data);
    const content=JSON.stringify(data);
    await assert.rejects(checkPacker({content,digest:createHash('sha256').update(content).digest('hex')}),edit.toString());
  }
});
