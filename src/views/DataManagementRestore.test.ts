import { shallowMount,flushPromises } from '@vue/test-utils'
import { it,vi,expect,beforeEach } from 'vitest'
import { ElMessage } from 'element-plus'
import View from './DataManagementView.vue'
const m=vi.hoisted(()=>({guard:null as any,pick:vi.fn(),prep:vi.fn(),cancel:vi.fn(),listBackups:vi.fn(),getLastRestoreResult:vi.fn(),error:vi.fn()}))
vi.mock('vue-router',()=>({onBeforeRouteLeave:(fn:any)=>{m.guard=fn},useRouter:()=>({replace:vi.fn()}),useRoute:()=>({query:{}})}))
vi.mock('../services/backend',()=>({isDesktopRuntime:()=>true,backend:{pickBackupFile:m.pick,prepareRestore:m.prep,cancelRestore:m.cancel,listBackups:m.listBackups,getLastRestoreResult:m.getLastRestoreResult,getLastDataMoveResult:vi.fn(async()=>null)}}))
vi.mock('../stores/app',()=>({useAppStore:()=>({dataRoot:'fixture',databaseHealthy:true})}))
vi.mock('element-plus',async(orig)=>({...await orig<typeof import('element-plus')>(),ElMessage:{success:vi.fn(),warning:vi.fn(),info:vi.fn(),error:m.error}}))
beforeEach(()=>{
  vi.clearAllMocks()
  m.listBackups.mockResolvedValue([])
  m.getLastRestoreResult.mockResolvedValue(null)
  m.cancel.mockResolvedValue(undefined)
})
function deferred<T>() {
  let resolve!: (value:T) => void
  const promise = new Promise<T>(done => { resolve = done })
  return { promise, resolve }
}
function mountPage() {
  return shallowMount(View,{global:{stubs:{ElButton:{template:'<button><slot/></button>'},ElDialog:true,ElDrawer:true}}})
}
it('serializes native pickers and ignores a file returned after the page leaves', async () => {
  const page=mountPage()
  await flushPromises()
  const picker=deferred<string>()
  m.pick.mockReturnValueOnce(picker.promise)
  const button=page.findAll('button').find(item=>item.text()==='从文件恢复')!
  await button.trigger('click')
  await button.trigger('click')
  expect(m.pick).toHaveBeenCalledTimes(1)
  expect(await m.guard()).toBe(false)
  page.unmount()
  picker.resolve('late.tqb')
  await flushPromises()
  expect(m.prep).not.toHaveBeenCalled()
})
it('cancels the owned plan if preparation finishes after unmount', async () => {
  const plan=deferred<{restoreToken:string}>()
  m.pick.mockResolvedValueOnce('sample.tqb')
  m.prep.mockReturnValueOnce(plan.promise)
  const page=mountPage()
  await flushPromises()
  await page.findAll('button').find(item=>item.text()==='从文件恢复')!.trigger('click')
  await flushPromises()
  page.unmount()
  plan.resolve({restoreToken:'late-plan'})
  await flushPromises()
  expect(m.cancel).toHaveBeenCalledWith('late-plan')
})
it('suppresses late error toasts after unmount in chooseBackupForRestore, loadBackups and loadLastRestoreResult (P2-6)', async () => {
  const plan=deferred<{restoreToken:string}>()
  let rejectBackups!: (reason?: unknown) => void
  let rejectRestoreResult!: (reason?: unknown) => void
  m.listBackups.mockImplementationOnce(()=>new Promise((_,reject)=>{ rejectBackups=reject }))
  m.getLastRestoreResult.mockImplementationOnce(()=>new Promise((_,reject)=>{ rejectRestoreResult=reject }))
  m.pick.mockResolvedValueOnce('sample.tqb')
  m.prep.mockReturnValueOnce(plan.promise)
  m.cancel.mockRejectedValueOnce(new Error('cleanup error'))

  const page=mountPage()
  await flushPromises()
  await page.findAll('button').find(item=>item.text()==='从文件恢复')!.trigger('click')
  await flushPromises()
  page.unmount()

  plan.resolve({restoreToken:'late-plan-fail-cancel'})
  rejectBackups(new Error('list failed'))
  rejectRestoreResult(new Error('restore result failed'))
  await flushPromises()

  expect(m.cancel).toHaveBeenCalledWith('late-plan-fail-cancel')
  expect(ElMessage.error).not.toHaveBeenCalled()
})
