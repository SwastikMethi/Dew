'use strict'
const providers=[
 ['ChatGPT','MessageCircle','Existing subscription via Codex','chatgpt'],
 ['Anthropic API','Cloud','Separate API billing','anthropic'],
 ['On this PC','Laptop','Local planning','ollama'],
 ['OpenAI','Cloud','Separate API billing','openai'],
 ['Google Gemini','Cloud','Google AI API','gemini'],
 ['OpenRouter','Cloud','Model gateway','openrouter'],
 ['DeepSeek','Cloud','DeepSeek API','deepseek'],
 ['Vercel AI Gateway','Cloud','Model gateway','vercel'],
 ['OpenAI-compatible','Cloud','Custom endpoint','openai-compatible']
].map(([name,icon,method,vendor])=>({name,icon,method,vendor}))
const voices=[['Whisper Large V3 Turbo','Local recognition'],['Shunya','Local recognition'],['Keyboard only','Type requests with the microphone off.']]
const $=(s,el=document)=>el.querySelector(s), $$=(s,el=document)=>[...el.querySelectorAll(s)]
const shell=$('#shell'),main=$('#view'),side=$('#rail'),sheet=$('#sheet'),actor=$('#waterDew'),bar=$('#session')
const reduced=matchMedia('(prefers-reduced-motion: reduce)')
icons.Windows='<svg viewBox="0 0 22 22" aria-hidden="true" fill="currentColor"><path d="M1 1h9v9H1zM12 1h9v9H12zM1 12h9v9H1zM12 12h9v9H12z"/></svg>'
const I=name=>icons[name]||'',pic=name=>'<img alt="" src="./media/'+name+(reduced.matches?'-still':'')+'.webp">'
const bars=()=>[.28,.58,.9,.43,.79,.98,.57,.31,.68,.36,.21].map((h,i)=>`<b style="--a:${h*100}%;--t:-${(i*11%17)*.13}s"></b>`).join('')
const escapeText=s=>String(s).replace(/[&<>"']/g,ch=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[ch]))
const btn=(act,copy,cls='',id='',rest='')=>`<button class="${cls}" data-do="${act}" data-id="${id}" ${rest}>${copy}</button>`
const ic=(act,name,title,id='')=>btn(act,I(name),'icon-only',id,`title="${title}" aria-label="${title}"`)
const badge=(name,tone='')=>`<span class="symbol ${tone}">${I(name)}</span>`
const label=(title,sub)=>`<span class="label"><strong>${title}</strong>${sub?`<small>${sub}</small>`:''}</span>`
const check=v=>`<span class="radio${v?' checked':''}">${v?I('Check'):''}</span>`
const next=I('ArrowRight'),chev=I('ChevronRight')
const sections={home:['House','Home'],providers:['Cloud','Providers'],models:['HardDrive','Local models'],voice:['AudioLines','Voice'],memory:['Bookmark','Memory'],settings:['Settings','Settings'],help:['BookOpen','Walkthrough']}
const flow=['welcome','tour','provider','planner','speech','finish']
const modes=['Preview','Guide','Background','Drive']
const modeDesc=['See the plan before any changes.','Follow the steps yourself.','Run the task in one app.','Let Dew work across your screen.']
let account,screenId='',tourIndex=0,chosen=0,speech=2,plan=0
let unmount=()=>{},cleanupModal=()=>{},toastTimer
const activeName=()=>escapeText(prefs.planner||'Configure in Providers')
const chosenVoice=()=>voices[prefs.voice][0]
const connected=i=>!!prefs.connections?.[providers[i].vendor]
const installed=i=>prefs.installed.includes(i)
const toast=message=>{
 const el=$('#toast')
 el.textContent=message;el.classList.add('visible');clearTimeout(toastTimer)
 toastTimer=setTimeout(()=>el.classList.remove('visible'),2900)
}
function dismiss(){
 cleanupModal();cleanupModal=()=>{}
 if(sheet.open)sheet.close()
 sheet.replaceChildren()
}
function modal(title,content,cls=''){
 dismiss()
 sheet.className=cls
 sheet.innerHTML=`<div class="dialog-title"><h2 id="modalTitle">${title}</h2>${ic('dismiss','X','Close')}</div>${content}`
 sheet.showModal()
}
let modelSearch=''
function film(mode){
 const setup=mode==='setup'
 const title=setup?'Complete setup walkthrough':'Meet Dew'
 const src=setup?'walkthrough':'film'
 modal(title,'<video playsinline autoplay controls aria-label="'+title+'" poster="./media/'+(setup?'walkthrough.jpg':'cover.jpg')+'"><source src="./media/'+src+'.mp4" type="video/mp4"></video>','film')
}
function modelResults(){
 const models=prefs.connections?.[providers[chosen].vendor]||[]
 const query=modelSearch.trim().toLowerCase()
 return models.map((name,i)=>name.toLowerCase().includes(query)?choice('plan',i,logo(chosen),escapeText(name),'',plan===i):'').join('')||
  note(query?'No models match this search.':'No models available.')
}
function updateModelSearch(){
 $('#model-results').innerHTML=modelResults()
 $('#clear-model-search').disabled=!modelSearch
}
function confirmAction(title,detail,action,id,verb){
 modal(title,`<p>${detail}</p><div class="row-end">${btn('dismiss','Cancel','subtle')}${btn(action,verb,'danger',id)}</div>`)
}
function showDesktop(i){
 modal(tasks[i].name,'<div id="samplePC"></div><div class="after-demo"><p aria-live="polite" id="result"></p>'+btn('example',I('RotateCcw')+'Replay','subtle',i)+'</div><div class="note">'+I('ShieldCheck')+'Practice desktop only. Your own files and apps stay untouched.</div>','practice')
 const pc=$('#samplePC');putDesk(pc);cleanupModal=demo(pc,i,str=>$('#result').textContent=str)
}
function logo(i){
 const x=providers[i]
 return `<span class="symbol provider p${i===0?0:i+1}">${I(x.icon)}</span>`
}
// Keep the 3D actor alive across the dashboard and walkthrough.
let animation=0
function displayDew(){
 const mount=$('.actor-slot')
 if(!mount)return
 mount.append(actor)
 const pose=mount.dataset.pose||'wave'
 let last=0
 function paint(t){
  if(!reduced.matches&&!document.hidden)animation=requestAnimationFrame(paint)
  if(t-last<15||shell.hidden||sheet.open||document.hidden)return
  const b=actor.getBoundingClientRect()
  if(!b.width||b.bottom<0||b.top>innerHeight)return
  last=t
  dew3D.render(actor,b.left+b.width*.5,b.top+b.height*.61,b.width,0,pose)
 }
 animation=requestAnimationFrame(paint)
}
document.addEventListener('visibilitychange',()=>{
 cancelAnimationFrame(animation)
 if(!document.hidden)displayDew()
})
function park(){
 cancelAnimationFrame(animation)
 if(actor.parentElement!==$('#parking'))$('#parking').append(actor)
}
function mountPage(dest,keep=false){
 if(!flow.includes(dest)&&!Object.hasOwn(sections,dest))dest='home'
 const searchFocus=keep&&document.activeElement?.id==='model-search'
 const position=searchFocus?document.activeElement.selectionStart:0
 const oldTop=main.scrollTop
 const listTop=keep?$('.setup-main',main)?.scrollTop:0
 const focus=keep&&document.activeElement?.dataset
 unmount();unmount=()=>{};park();dismiss()
 shell.classList.remove('menu')
 shell.classList.toggle('onboarding',flow.includes(dest))
 shell.classList.toggle('arrival',dest==='welcome'||dest==='finish')
 screenId=dest
 shell.dataset.page=dest
 side.innerHTML=rail()
 main.innerHTML=pages[dest]()
 main.scrollTop=keep?oldTop:0
 const list=$('.setup-main',main)
 if(list)list.scrollTop=listTop||0
 if(searchFocus&&$('#model-search')){
  $('#model-search').focus({preventScroll:true})
  $('#model-search').setSelectionRange(position,position)
 }
 else if(!keep)main.focus({preventScroll:true})
 else if(focus?.do)$$('button',main).find(e=>e.dataset.do===focus.do&&e.dataset.id===focus.id)?.focus({preventScroll:true})
 else if(focus?.key)$$('select',main).find(e=>e.dataset.key===focus.key)?.focus({preventScroll:true})
 if(dest==='tour')playTour()
 if(dest==='welcome')cycleSamples()
 displayDew()
 document.title=(sections[dest]?.[1]||'Welcome')+' · Dew for Windows'
}
