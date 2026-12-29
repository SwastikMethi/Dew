'use strict'
let prefs,appBusy=false
const bridge=window.chrome.webview
const send=(...m)=>bridge.postMessage([...m,account?.epoch??0])
const change=(key,value)=>send('set',key,value)
function refreshScreen(name,manual=false){
 if(name==='settings')send('logs','size')
 if(name==='providers'&&account.email)send('vault','list','')
 if(['voice','models','speech'].includes(name))send('local','speech','list','')
 if(name==='memory'&&account.email)send('notes','list')
 if(manual)send('refresh')
}
function go(name){
 if(name==='home'&&!prefs.complete)change('complete',true)
 if(!prefs.service.pending&&(!appBusy||name==='settings'||name==='memory'))refreshScreen(name)
 mountPage(name)
}
function savedKeys(){
 if(!account.email)return ''
 const rows=prefs.service.saved||[]
 const issue=prefs.service.vaultError
 const verify=prefs.service.vaultCode==='verification-expired'&&account.email
 const active=providers[prefs.active]
 const save=active&&!['chatgpt','ollama'].includes(active.vendor)?btn('saveKey','Save current key','secondary'):''
 return group('Saved keys',(issue?note(escapeText(issue))+(verify?btn('reverify','Verify email','secondary','',account.pending||account.code?'disabled':''):btn('refreshKeys',prefs.service.vaultCode==='key-changed'?'Refresh saved keys':'Retry','secondary')):'')+(rows.map((r,i)=>item(escapeText(r.provider),escapeText(r.destination)+' · '+escapeText(r.model),'<div class="row-actions">'+btn('restoreKey','Restore','secondary',i)+ic('removeKey','Trash2','Remove saved key',i)+'</div>')).join('')||note(issue?'':prefs.service.pending?'Loading saved keys…':'No saved keys loaded.')),save)+note('Use Verify email if you need a fresh code to save, restore or remove a key.')
}
function providerPage(){
 return page('Providers','Choose how Dew turns your requests into actions.',
 (prefs.active===null?'':group('Planning model',item(activeName(),providers[prefs.active].name,btn('activate','Change','secondary',prefs.active))))+group('Available providers',providers.map((p,i)=>item(p.name,p.method,'<div class="row-actions">'+btn('activate',p.vendor==='ollama'?'Manage':connected(i)?'Choose model':'Connect','secondary',i)+(connected(i)?ic('disconnect','Unplug','Disconnect '+p.name,i):'')+'</div>',logo(i))).join(''))+
 accountGroup('Sign in to sync saved API keys')+savedKeys()+note('Cloud planners may receive task text and approved screen context. Voice processing stays on this PC.'))
}
const speechKeys=['turbo','shunya','libra']
const gb=n=>n<1e9?Math.ceil(n/1e6)+' MB':(n/1e9).toFixed(1)+' GB'
const speechInfo=i=>prefs.service.speech?.rows[speechKeys[i]]
const gpuInfo=i=>prefs.service.speech?.rows[speechKeys[i]+'-cuda']
const deviceKey=i=>speechKeys[i]+'Device'
const speechName=i=>i===2?'Libra':voices[i][0]
function gpuIssue(i){
 const gpu=gpuInfo(i)
 return !gpu?'Checking GPU support…':gpu.installed&&gpu.gpu?'':gpu.issue
}
function speechDetail(i){
 const row=speechInfo(i)
 if(!row)return installed(i)?'Installed locally':'Local processing'
 if(!row.installed)return row.issue?escapeText(row.issue):gb(row.remaining)+' on CPU'
 const status=i===2?prefs.libra:prefs.inputStatus?.[0]===speechKeys[i]?prefs.inputStatus[1]:'Idle'
 return [gb(row.used+(gpuInfo(i)?.used||0)),status,i===2&&prefs.libraFallback?'GPU unavailable':''].filter(Boolean).join(' · ')
}
function chooseDownload(i,device=0){
 const row=speechInfo(i),gpu=gpuInfo(i),issue=gpuIssue(i)
 if(!row||!gpu||prefs.service.pending){
  if(!prefs.service.pending)send('local','speech','list','')
  return toast('Wait for the device check and try again.')
 }
 if(row.issue&&!row.installed)return toast(row.issue)
 const total=gb(row.remaining+gpu.remaining)
 const options=['Automatic (recommended) · '+total,'CPU · '+gb(row.remaining),'GPU · '+total]
 modal(speechName(i),issue?note('CPU only · '+gb(row.remaining))+note(escapeText(issue)):
  select('downloadDevice',options,device,'Processing device for '+speechName(i))+
  note('Automatic prefers GPU when available. GPU requests acceleration and reports a fallback. Both include CPU support.')+
  (gpu.remaining?note('GPU files add '+gb(gpu.remaining)+(i===2?' including separate Libra weights.':'.')):'')+
  (row.installed?note('Your installed model will be kept.'):''))
 const footer=document.createElement('div')
 footer.className='row-end'
 footer.innerHTML=btn('dismiss','Cancel','subtle')+btn('confirmSpeech','Download','primary',i)
 sheet.append(footer)
}
function downloadProgress(){
 const p=prefs.service.progress
 if(!p)return ''
 const pct=p.total?Math.floor(100*p.done/p.total):0
 return '<div class="downloading" role="status"><progress aria-label="Download" max="100" '+(p.total?'value="'+pct+'"':'')+'></progress><span>'+(p.total?pct+'%':escapeText(p.progress))+'</span>'+ic('cancel','X','Cancel download')+'</div>'
}
function speechRow(i){
 const row=speechInfo(i),name=i===2?'Libra':voices[i][0]
 const on=row?.installed||i<2&&installed(i)
 const active='<span class="active-label">'+I('Check')+'Active</span>'
 const downloading=prefs.service.progress?.speech
 const gpu=gpuInfo(i),issue=gpuIssue(i)
 const repair=btn('repairSpeech','Repair…','secondary',i,prefs.service.pending?'disabled':'')
 const loading=downloading===speechKeys[i]||downloading===speechKeys[i]+'-cuda'
 const controls=loading?downloadProgress():on?'<div class="row-actions">'+(i===2?'':prefs.voice===i?active:btn('use','Use','secondary',i))+(row?.installed?repair+ic('removeSpeech','Trash2','Remove '+name,i):'')+'</div>':
 btn('getSpeech',I('Download')+(row?.cached?'Resume':'Download'),'secondary',i,prefs.service.pending||!row||row.issue?'disabled':'')+(row?.cached?ic('removeSpeech','Trash2','Discard partial download',i):'')
 const mainRow=item(name,speechDetail(i),controls,badge('AudioLines','sky'))
 if(!row?.installed||loading||!gpu)return mainRow
 const device=prefs[deviceKey(i)]??0
 const status=issue?escapeText(issue):gpu.installed?'GPU files installed':gb(gpu.remaining)+' GPU download'
 const action=issue?'CPU only':select(deviceKey(i),['Automatic','CPU','GPU'],device,name+' processing device',prefs.service.pending)
 const enable=!issue&&!gpu.installed?btn('enableGpu',gpu.cached?'Resume GPU download':'Enable GPU','secondary',i,prefs.service.pending?'disabled':''):''
 const retry=!issue&&gpu.installed&&speechDetail(i).includes('GPU unavailable')?btn('retryGpu','Retry GPU','secondary',i):''
 return mainRow+item('Processing device',status,'<div class="row-actions">'+enable+retry+action+'</div>')
}
function spokenReplies(){
 return group('Spoken replies',speechRow(2))
}
function voicePage(){
 return page('Voice','Choose how you talk to Dew.',
 group('Voice input',speechRow(0)+speechRow(1)+item('Keyboard only',voices[2][1],prefs.voice===2?'<span class="active-label">'+I('Check')+'Active</span>':btn('use','Use','secondary',2),badge('Keyboard')))+
 spokenReplies()+
 group('Conversation',switcher('sound','Sound cues','Play a soft chime when a voice session starts or stops.'))+
 note('Speech stays on this PC. Download Libra for spoken replies. Text replies are always available.'),btn('launch',I('PanelTop')+'Try the bar','subtle'))
}
function modelsPage(){
 const {inventory:a,progress:p,pending,speech:v}=prefs.service
 const used=(a?.used||0)+Object.values(v?.rows||{}).reduce((sum,r)=>sum+r.used+(r.cached||0),0)
 const free=a?.free??v?.free
 const storage=free==null?'':'<div class="storage">'+I('HardDrive')+label(used?gb(used)+' on this PC':'No models installed',gb(free)+' available')+'<div class="meter"><i style="width:'+100*used/(used+free||1)+'%"></i></div></div>'
 const rows=a?Object.entries(a.catalog).map(([name,size],i)=>{
  const on=a.installed[name]
  const buttons=on?(name.endsWith('-instruct')?btn('localUse','Use','secondary',i):'')+ic('removeLocal','Trash2','Remove model',i):btn('pull',I('Download')+'Download','secondary',i,pending||!a.compatible?'disabled':'')
  return item(escapeText(name),on?gb(on):'Allow '+gb(size)+(a.runtime?'':' plus '+gb(a.size)+' for Ollama'),'<div class="row-actions">'+buttons+'</div>',badge('Cpu','violet'))
 }).join(''):note(pending?'Checking this PC...':'Inventory unavailable. Check the bundled runtime and try again.')
 return page('Local models','Manage the models you want to run on this PC.',storage+
 group('Speech recognition',speechRow(0)+speechRow(1))+spokenReplies()+
 group('Task planning',(p&&!p.speech?downloadProgress():'')+rows,pending&&!prefs.service.speechPending?btn('cancel','Cancel','secondary'):btn('reload','Refresh','plain')))
}
function localName(i){return Object.keys(prefs.service.inventory.catalog)[i]}
function settingsPage(){
 return page('Settings','Defaults for new sessions. Change the current task from the floating bar.',
 group('General',switcher('sound','Sound cues','Play a tone when listening starts or stops.')+switcher('startup','Launch at sign-in','Start Dew in the tray with the microphone off.')+item('Show or hide the bar',prefs.hotkey===null?'Shortcut unavailable':'Available while Dew is running',select('shortcut',['Ctrl + Space','Alt + D','Ctrl + Shift + K'],prefs.shortcut,'Keyboard shortcut')))+
 group('New sessions',item('Default mode',modeDesc[prefs.mode],select('mode',modes,prefs.mode,'Default mode'))+
 switcher('drive','Allow Drive','Share the primary screen and control the mouse and keyboard across apps. Press Esc twice to stop.'))+
 (prefs.python?group('Integrations',item('MCP server','Connect a trusted client to the local brain.',btn('mcp','View configuration','secondary'))):'')+
 group('Diagnostics',switcher('detailedLogs','Detailed diagnostic logs','Requests, actions and errors may contain personal details. Dew filters sensitive data and stores logs on this device for seven days. Changes apply immediately. Turning this off keeps existing logs until expiry or deletion.')+
 item(prefs.logs?.bytes==null?'Storage unavailable':prefs.logs.bytes.toLocaleString()+' bytes used',escapeText(prefs.logs?.folder||''),btn('openLogs','Open folder','secondary'))+
 item('Clear detailed logs','Basic failure reports are kept separately.',btn('clearLogs','Delete logs','secondary')))+
 group('First launch',item('Introduction','Replay the introduction and adjust your setup.',btn('go','Replay','secondary','welcome'))))
}
function accountGroup(label){
 const a=account
 const sign=a.clearFailed?'logout':a.retry?'retry':a.code?'verify':a.email?'logout':'otp'
 const disabled=a.pending||!a.configured?'disabled':''
 return group('Account',item(escapeText(a.email||label),escapeText(a.message||(!a.configured?'Supabase is unavailable on this installation.':'')),
 btn(sign,({logout:'Sign out',retry:'Retry',verify:'Enter code',otp:'Sign in'})[sign],'secondary','',disabled)+(a.code?btn('back','Cancel','plain'):sign==='logout'&&a.email&&screenId==='providers'?btn('reverify','Verify email','plain','',disabled):'')))
}
function memoryPage(){
 const a=account
 return page('Memory','Decide what Dew remembers between conversations.',accountGroup('Sign in to save memories')+
 (!a.email?'':group('Preferences',switcher('remember','Use saved memories','Pause recall and new saves. Your list stays here.'))+
 group('Saved memories',a.notes.map((r,i)=>item(escapeText(r.body),escapeText(r.kind),'<div class="row-actions">'+(a.paused?'':btn('edit','Edit','plain',i))+ic('forget','Trash2','Forget memory '+(i+1),i)+'</div>',badge('Bookmark'))).join('')||note('No memories loaded.'),
 btn('refresh','Refresh','plain')+btn('add',I('Plus')+'Add memory','secondary','',a.paused||a.saving?'disabled':''))+note(escapeText(a.sync||'Changes sync with your Dew account.'))))
}
const pages={welcome,tour,provider,planner,speech:speechSetup,finish,home:homePage,providers:providerPage,models:modelsPage,voice:voicePage,memory:memoryPage,settings:settingsPage,help:helpPage}
function promptValue(title,type,submit,value=''){
 modal(title,'<form><label>'+title+(type==='note'?'<textarea rows="4" maxlength="300" required></textarea>':'<input autocomplete="off" required type="'+type+'">')+'</label><div class="row-end">'+btn('dismiss','Cancel','subtle','','type="button"')+'<button type="submit" class="primary">Continue</button></div></form>')
 const field=$('textarea,input',sheet)
 field.value=value
 field.focus()
 $('form',sheet).onsubmit=e=>{
  e.preventDefault()
  const v=field.value.trim()
  if(v){dismiss();submit(v)}
 }
}
const actions={
 film,example:showDesktop,dismiss,go,menu:()=>shell.classList.toggle('menu'),
 openLogs:()=>send('logs','open'),
 clearLogs:()=>confirmAction('Delete detailed logs?','This permanently deletes Dew’s detailed session logs on this device.','deleteLogs','','Delete logs'),
 deleteLogs(){dismiss();send('logs','delete')},
 mcp(){
  const config={mcpServers:{dew:{command:prefs.python,args:['-I','-B','-m','freefall.cli','mcp']}}}
  modal('MCP server',note('Add this entry to a trusted client\'s configuration. The client can request desktop actions through Dew.')+'<textarea readonly rows="12" aria-label="MCP configuration"></textarea>')
  $('textarea',sheet).value=JSON.stringify(config,null,2)
  $('textarea',sheet).select()
 },
 reload:()=>go('models'),
 cancel:()=>send('cancel','ollama'),
 getSpeech:i=>chooseDownload(i),
 enableGpu:i=>chooseDownload(i,2),
 retryGpu:i=>change(deviceKey(i),prefs[deviceKey(i)]??0),
 confirmSpeech(i){
  const device=Number($('[data-key=downloadDevice]',sheet)?.value??1)
  dismiss()
  send('local','speech','pull',speechKeys[i],device)
 },
 repairSpeech(i){
  const choices=gpuInfo(i)?.installed?
   '<fieldset class="repair-files"><legend>Files to check</legend><label><input type="radio" name="files" value="model" checked> Model files</label><label><input type="radio" name="files" value="gpu"> GPU files</label></fieldset>':''
  modal('Repair '+speechName(i),choices+note('Dew will check the files and download replacements only if needed.')+
   '<div class="row-end">'+btn('dismiss','Cancel','subtle')+btn('confirmRepair','Start repair','primary',i)+'</div>')
 },
 confirmRepair(i){
  const gpu=$('input[name=files]:checked',sheet)?.value==='gpu'
  dismiss()
  send('local','speech','repair',speechKeys[i]+(gpu?'-cuda':''))
 },
 removeSpeech(i){
  confirmAction('Remove model?',(i===2?'Libra':voices[i][0])+' and its runtime will be removed from this PC.','deleteSpeech','','Remove')
  actions.deleteSpeech=()=>{dismiss();send('local','speech','delete',speechKeys[i])}
 },
 pull:i=>send('local','ollama','pull',localName(i)),
 localUse(i){chosen=providers.findIndex(p=>p.vendor==='ollama');plan=prefs.connections.ollama.indexOf(localName(i));go('planner')},
 removeLocal(i){
  const name=localName(i)
  confirmAction('Remove model?',escapeText(name)+' will be removed from Dew on this PC.','deleteLocal','','Remove')
  actions.deleteLocal=()=>{dismiss();send('local','ollama','delete',name)}
 },
 launch:()=>send('launch'),tour(){tourIndex=0;go('tour')},
 lesson(i){if(i<0)go('welcome');else if(i>=lessons.length)go(prefs.complete?'home':'provider');else{tourIndex=i;mountPage('tour')}},
 provider(i){modelSearch='';chosen=i;mountPage('provider',true)},
 saveKey(){
  const v=providers[prefs.active].vendor
  confirmAction('Save or replace key?',escapeText(prefs.destinations[v])+' · Encrypt this key in Supabase Vault for your Dew account.','vaultConfirm','','Save')
  actions.vaultConfirm=()=>{dismiss();send('vault','save',v)}
 },
 restoreKey(i){vaultAction(i,'restore')},removeKey(i){vaultAction(i,'remove')},
 disconnect(i){send('disconnect',providers[i].vendor)},
 activate(i){modelSearch='';chosen=i;actions['connect-next']()},
 'connect-next'(){
  if(providers[chosen].vendor==='ollama')return go('models')
  if(connected(chosen)){plan=0;return go('planner')}
  connect(providers[chosen])
 },
 plan(i){plan=i;mountPage('planner',true)},
 clearModelSearch(){modelSearch='';$('#model-search').value='';updateModelSearch();$('#model-search').focus()},
 'plan-next'(){
  const p=providers[chosen]
  if(!prefs.connections[p.vendor]?.[plan])return
  modal('Check screen support',note('Send a generated test image to '+escapeText(prefs.destinations[p.vendor]||p.name)+' using '+escapeText(prefs.connections[p.vendor][plan])+'. No desktop data is sent.'+(p.vendor==='chatgpt'?' This uses Codex.':providers[chosen].vendor==='ollama'?' This runs on this PC.':' API charges may apply.'))+'<div class="row-end">'+btn('dismiss','Cancel','plain')+btn('check','Test and select','primary')+'</div>')
 },
 check(){dismiss();send('planner',providers[chosen].vendor,plan)},
 speech(i){speech=i;mountPage('speech',true)},
 finish(){if(speech<2&&!installed(speech))return actions.getSpeech(speech);change('voice',speech);change('complete',true);go('finish')},
 use:i=>change('voice',i),
 toggle(k){
  if(k==='remember')change('paused',prefs.remember)
  else if(k==='drive'&&!prefs.drive)confirmAction('Allow Drive?','Dew can share the primary screen with the planner and operate your mouse and keyboard across apps. Press Esc twice to stop.','allow','','Allow Drive')
  else change(k,!prefs[k])
 },
 allow(){dismiss();change('drive',true)},
 reverify:()=>send('account','reverify'),
 otp:()=>promptValue('Email address','email',v=>send('account','otp',v)),
 verify:()=>promptValue('Email code','text',v=>send('account','verify',v)),
 back:()=>send('account','back'),retry:()=>send('account','retry'),logout:()=>send('account','logout'),
 refreshKeys:()=>send('vault','list',''),
 refresh:()=>send('notes','list'),
 add:()=>promptValue('Add memory','note',v=>send('notes','add',v)),
 edit(i){const r=account.notes[i];promptValue('Edit memory','note',v=>send('notes','edit',r.id,r.revision,v),r.body)},
 forget(i){
  const r=account.notes[i]
  confirmAction('Forget memory?',escapeText(r.body),'remove','','Forget')
  actions.remove=()=>{dismiss();send('notes','delete',r.id,r.revision)}
 }
}
function vaultAction(i,op){
 const row=prefs.service.saved[i],title=op==='restore'?'Restore':'Remove'
 confirmAction(title+' saved key?',escapeText(row.provider+' · '+row.destination)+(op==='restore'?' · Use this key to load models from this destination.':' · This does not revoke your key at the provider.'),'vaultConfirm','',title)
 actions.vaultConfirm=()=>{dismiss();send('vault',op,row.provider,row.revision)}
}
function connect(p){
 if(p.vendor==='chatgpt')return send('connect','chatgpt','','')
 const custom=p.vendor==='openai-compatible'
 modal(p.name,'<form autocomplete="off">'+(custom?'<label>Server URL<input type="url" required placeholder="https://host.example/v1" id="endpoint"></label>':'')+'<label>API key<input id="apiKey" type="password" autocomplete="new-password" '+(custom?'':'required')+'></label>'+note('This key stays in the current Dew session. Sign-out or exit clears it.')+'<div class="row-end">'+btn('dismiss','Cancel','plain')+'<button class="primary">Load models</button></div></form>')
 $('form',sheet).onsubmit=e=>{
  e.preventDefault()
  const url=$('#endpoint')?.value.trim()||'',key=$('#apiKey').value.trim()
  dismiss()
  if(custom){
   modal('Approve destination',note('Send the connection request and any entered key to '+escapeText(url)+'?')+'<div class="row-end">'+btn('dismiss','Cancel','plain')+btn('approveServer','Connect','primary')+'</div>')
   actions.approveServer=()=>{send('connect',p.vendor,key,url);dismiss()}
   cleanupModal=()=>{delete actions.approveServer}
  }else send('connect',p.vendor,key,url)
 }
}
let lastRevision=0
function homeActivity(kind){
 if(screenId==='home'&&!sheet.open&&!document.hidden&&!reduced.matches)dew3D.activity(kind)
}
if(window.BroadcastChannel){
 const activity=new BroadcastChannel('dew-mascot')
 activity.onmessage=e=>{
  if(e.data==='typing'&&Date.now()-e.timeStamp-performance.timeOrigin<1000)homeActivity('typing')
 }
}
document.addEventListener('pointermove',()=>homeActivity(),{passive:true})
document.addEventListener('keydown',()=>homeActivity())
document.addEventListener('click',e=>{
 if(e.target.closest('button:not(#waterDew)'))homeActivity('button')
 else homeActivity()
},true)
document.addEventListener('click',e=>{
 const t=e.target.closest('[data-do]')
 if(!t||t.disabled)return
 e.preventDefault()
 const {do:act,id}=t.dataset
 if(Object.hasOwn(actions,act))actions[act](id&&/^-?\d+$/.test(id)?+id:id)
})
document.addEventListener('change',e=>{
 const key=e.target.dataset.key,value=+e.target.value
 if(key==='downloadDevice')return
 const i=speechKeys.findIndex(k=>key===k+'Device')
 if(i>=0&&value!==1&&!gpuInfo(i)?.installed){
  e.target.value=String(prefs[key]??0)
  chooseDownload(i,value)
 }else if(key)change(key,value)
})
document.addEventListener('input',e=>{
 if(e.target.id==='model-search'){modelSearch=e.target.value;updateModelSearch()}
})
document.addEventListener('keydown',e=>{
 if(e.key==='Escape')shell.classList.remove('menu')
 if(e.ctrlKey&&!e.altKey&&!e.shiftKey&&e.code==='KeyR'){
  e.preventDefault()
  if(!e.repeat&&prefs&&!appBusy&&!sheet.open&&!account.pending&&!account.code&&!account.saving&&!prefs.service.pending)refreshScreen(screenId,true)
 }
})
const reportPanel=$('#error-report'),reportButton=$('#send-report')
let reportId='',loadingTimer
const reportLabels={'restore-key':'Restore key','saved-key':'Saved keys',account:'Dew account',provider:'Provider',speech:'Speech','local-model':'Local model',memory:'Memory',settings:'Settings',app:'Dew'}
const reportCodes={'verification-expired':'Verification expired','key-changed':'Key changed',network:'Connection failed',unavailable:'Service unavailable',unknown:'Unknown error'}
function updateReport(report,message){
 reportPanel.hidden=!report
 if(!report){reportId='';return}
 reportId=report.id
 $('#report-message').textContent=message
 $('#report-summary').textContent='Dew '+report.version+' · '+reportLabels[report.operation]+' · '+reportCodes[report.code]
 reportButton.disabled=report.state==='sending'||report.state==='sent'
 reportButton.textContent={ready:'Send feedback',sending:'Sending…',sent:'Feedback sent',retry:'Retry feedback'}[report.state]
}
reportButton.onclick=e=>{if(e.isTrusted&&reportId){reportButton.disabled=true;reportButton.textContent='Sending…';send('feedback','send',reportId)}}
$('#close-report').onclick=e=>{if(e.isTrusted){send('feedback','dismiss',reportId);reportPanel.hidden=true}}
$('#report-logs').onclick=e=>{if(e.isTrusted)send('feedback-logs')}
$('#report-details').onclick=e=>{if(e.isTrusted)send('feedback-form')}
function showLoading(message){
 const loading=$('#screen-loading')
 if(!message){
  clearTimeout(loadingTimer);loadingTimer=undefined
  loading.hidden=true;main.removeAttribute('aria-busy')
 }else{
  $('span',loading).textContent=message
  main.setAttribute('aria-busy','true')
  loadingTimer??=setTimeout(()=>{loading.hidden=false},180)
 }
}
sheet.addEventListener('cancel',e=>{
 e.preventDefault()
 if(sheet.classList.contains('loading'))actions.cancel()
 else dismiss()
})
reduced.addEventListener('change',()=>{park();dew3D.hide();mountPage(screenId,true)})
$('#navOpen').innerHTML=I('Menu')
bridge.addEventListener('message',({data})=>{
 const old=account
 const vendor=providers[chosen]?.vendor
 const previousModels=prefs?.connections?.[vendor]
 const selected=previousModels?.[plan]
 appBusy=!!data.busy
 account=data.account
 const models=data.planners||{}
 prefs={mode:3,sound:true,shortcut:0,voice:2,libraDevice:0,service:models,python:data.python,inputStatus:data.inputStatus,libra:data.libra,libraFallback:data.libraFallback,preferred:data.prefs?.planner,...data.prefs,logs:data.logs,detailedLogs:data.prefs?.detailedLogs===true,connections:models.connections||{},destinations:models.destinations||{},
 active:models.active?providers.findIndex(p=>p.vendor===models.active[0]):null,planner:models.active?.[1],installed:data.installed||[],startup:data.startup,drive:data.drive,hotkey:data.hotkey,remember:!!account.email&&!account.paused}
 updateReport(data.feedback,data.feedbackMessage)
 const waiting=account.pending?'Checking your Dew account…':
  account.saving?'Syncing memory…':
  models.pending&&!models.checking&&!models.progress?
   (models.speechPending?'Checking speech models…':screenId==='providers'?'Working with saved keys…':
   screenId==='models'?'Checking local models…':'Loading…'):''
 showLoading(waiting)
 if(screenId==='planner'&&!sheet.open&&selected!==undefined){
  const current=prefs.connections[vendor]||[]
  if(current.length!==previousModels.length||current.some((name,i)=>name!==previousModels[i])){
   plan=current.indexOf(selected)
   mountPage('planner',true)
  }
 }
 if(data.chooseProvider){dismiss();lastRevision=models.revision;speech=prefs.voice;go(prefs.complete?'providers':'provider')}
 else if(!screenId){lastRevision=models.revision;speech=prefs.voice;mountPage(prefs.complete?'home':'welcome')}
 else if(old.epoch!==account.epoch){dismiss();mountPage(flow.includes(screenId)?'provider':screenId);if(account.email)screenId==='providers'?actions.refreshKeys():actions.refresh()}
 else if(!sheet.open&&['home','settings','memory','voice','providers','models','speech'].includes(screenId)){
  const current=$('.downloading',main)
  if(models.progress&&current&&lastRevision===models.revision){
   const {done,total,progress}=models.progress,bar=$('progress',current)
   if(total)bar.value=Math.floor(100*done/total)
   else bar.removeAttribute('value')
   $('span',current).textContent=total?bar.value+'%':progress
  }
  else if(!models.progress||['models','voice','speech'].includes(screenId))mountPage(screenId,true)
 }
 if(account.code&&!old?.code&&['memory','providers'].includes(screenId))actions.verify()
 if(old?.code&&old.pending&&!account.code&&account.email&&screenId==='providers'&&old.epoch===account.epoch)actions.refreshKeys()
 if(models.checking){
  if(!sheet.open||!sheet.classList.contains('loading')){
   dismiss()
   sheet.className='loading'
   sheet.innerHTML='<span class="mark"></span><h2 id="modalTitle" role="status"></h2><progress aria-labelledby="modalTitle"></progress>'+btn('cancel','Cancel','secondary')
   sheet.showModal()
  }
  $('#modalTitle',sheet).textContent=models.progress?.progress||'Connecting'
 }else if(sheet.open&&sheet.classList.contains('loading')){
  dismiss()
  sheet.className=''
  if(models.resume||screenId==='providers')mountPage(screenId,true)
 }
 if(models.revision!==lastRevision){
  lastRevision=models.revision
  const event=models.event
  if(event?.action==='repair'&&!event.error)toast('Local speech files verified.')
  if(event?.action==='list'&&!event.error&&screenId==='models')send('local','ollama','list','')
  if(!event?.error&&event?.action==='pull'&&screenId==='speech'&&event.speech===speechKeys[speech]&&installed(speech))actions.finish()
  if(event?.connected){modelSearch='';chosen=providers.findIndex(p=>p.vendor===event.connected);plan=prefs.preferred?.[0]===event.connected?Math.max(0,prefs.connections[event.connected].indexOf(prefs.preferred[1])):0;go('planner')}
  if(event?.selected)go(prefs.complete?'providers':'speech')
 }
})
send('ready')
