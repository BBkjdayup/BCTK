import {mount,flushPromises} from '@vue/test-utils'
import {it,vi,expect} from 'vitest'
import AdminApp from '../../website/admin/AdminApp.vue'
it('opens two grants while the first plan lookup is slow',async()=>{
  HTMLDialogElement.prototype.showModal=function(){this.setAttribute('open','')}
  HTMLDialogElement.prototype.close=function(){this.removeAttribute('open')}
  const owners=['甲老师','乙老师'].map((username,i)=>({id:`00000000-0000-4000-8000-00000000000${i}`,username,email:null,account_status:'active',plan_id:'custom',plan_name:'定制',seat_limit:5,starts_on:'2026-09-01',ends_on:'2027-08-01',paused:false,version:1,status:'active'}))
  const plans={items:[{id:'custom',name:'定制',kind:'custom',seats:null,enabled:true,version:1}]}
  const ok=(data:any)=>({ok:true,status:200,json:async()=>data})
  let first:(v:unknown)=>void,second:(v:unknown)=>void
  const waits=[new Promise(r=>{first=r}),new Promise(r=>{second=r})]
  let calls=0; const writes:any[]=[]
  vi.stubGlobal('fetch',vi.fn(async(url:string, opts:any)=>{
    if(url.endsWith('/session'))return ok({username:'审核员',csrf_token:'test',write_authorized_until:'2099-01-01T00:00:00Z'})
    if(url.endsWith('/plans'))return await waits[calls++]
    if(opts?.method==='PUT') {writes.push({url,body:JSON.parse(opts.body)});return ok({})}
    return ok({items:owners,has_more:false})
  }))
  const wrapper=mount(AdminApp);await flushPromises()
  try{
    const buttons=wrapper.findAll('.users-table button').filter(b=>b.text()==='编辑授权')
    await buttons[0]!.trigger('click');await buttons[1]!.trigger('click'); second!(ok(plans)); await flushPromises()
    const heading=()=>wrapper.get('dialog').text().slice(0,95)
    const firstVisible=heading();await wrapper.get('dialog input[type=number]').setValue(20)
    first!(ok(plans));await flushPromises(); const after=heading()
    const resetValue=(wrapper.get('dialog input[type=number]').element as HTMLInputElement).value
    await wrapper.get('dialog input[type=number]').setValue(21);await wrapper.get('dialog textarea').setValue('学员人数调整')
    await wrapper.get('dialog form').trigger('submit');await flushPromises();await wrapper.get('dialog form').trigger('submit');await flushPromises()
    expect(writes.length).toBe(1)
    expect(firstVisible).toContain('乙老师')
    expect(after).toContain('乙老师')
    expect(resetValue).toBe('20')
    expect(writes[0]).toMatchObject({url:'/admin-api/v1/users/'+owners[1]!.id+'/grant',body:{seat_limit:21}})
  }finally{wrapper.unmount();vi.unstubAllGlobals()}
})
