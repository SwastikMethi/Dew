'use strict'
const railButton=([key,[icon,title]])=>btn('go',I(icon)+title,'nav-item',key,screenId===key?'aria-current="page"':'')
function rail(){
 const items=Object.entries(sections)
 return `<div class="nav-group">${items.slice(0,5).map(railButton).join('')}</div>
 <div class="nav-group">${items.slice(5).map(railButton).join('')}</div>
 <div class="rail-tail">${btn('launch',I('PanelTop')+'Floating bar','secondary wide')}
 </div>`
}
function bubbles(){
 return '<div class="beads" aria-hidden="true">'+[[16,32,44],[76,23,18],[87,55,48],[84,42,9],[23,62,19],[10,52,10],[63,14,10],[33,22,13],[68,66,22],[88,26,30],[14,70,9],[91,66,15]].map(([x,y,s],i)=>`<i class="bubble" style="left:${x}%;top:${y}%;--size:${s}px;--lag:-${i*.81}s"></i>`).join('')+'</div>'
}
const actorSlot=pose=>`<div class="actor-slot" data-pose="${pose}"></div>`
const filmBtn=()=>btn('film',I('CirclePlay')+'Watch intro <small>1:00</small>','film-link')
const dots=i=>`<div class="steps" aria-label="Step ${i+1} of 3">${['Provider','Planner','Voice'].map((name,j)=>`<span class="${i===j?'current':j<i?'past':''}"><b>${j<i?I('Check'):j+1}</b>${name}</span>`).join('')}</div>`
function welcome(){
 return `<div class="intro enter">
 <div class="intro-text">
  <div class="eyeline">${I('Windows')} Dew for Windows</div>
  <h1>Hi, I’m <em>Dew.</em></h1>
  <p>Tell me what you need. I’ll work across your apps and remember how you like things done.</p>
  <div class="start-actions">${btn('tour','Take the tour'+next,'primary big')+btn('go','Skip to setup','plain','provider')}</div>
 </div>
 <div class="vista">${bubbles()}<div class="ripples"><i></i><i></i><i></i></div>${actorSlot('wave')}
  <button class="ask-sample" data-do="example" data-id="0" aria-label="Try a sample task">
   <span class="pulse-icon">${I('AudioLines')}</span><span class="sample-copy">“Sort my downloads by type.”</span>${chev}
  </button>
 </div>
 <div class="intro-base">${filmBtn()}${btn('go','Open dashboard'+chev,'skip','home')}</div></div>`
}
function cycleSamples(){
 if(reduced.matches)return
 let i=0
 const el=$('.ask-sample')
 const timer=setInterval(()=>{
  if(sheet.open||document.hidden||shell.hidden||el.matches(':hover, :focus'))return
  i=(i+1)%3;el.dataset.id=i
  const copy=$('.sample-copy',el);copy.textContent=tasks[i].command
  copy.animate([{opacity:0,transform:'translateY(5px)'},{opacity:1,transform:'none'}],{duration:400})
 },4300)
 unmount=()=>clearInterval(timer)
}
const lessons=[
 ['Speak naturally.','Start the mic once. Say “Open Downloads,” then “Sort these by type.” Dew follows along until you pause.','Voice'],
 ['Pick up where you left off.','Ask Dew to remember a layout. Next time, “Open my usual workspace” is enough.','Memory'],
 ['Stay in control.','Ask for an email draft. Review it, then decide whether to send it or keep it for later.','Actions']
]
function tour(){
 const [name,text]=lessons[tourIndex]
 return `<div class="tour-page enter">
 <div class="tour-nav">${btn('go',I('ArrowLeft')+'Welcome','plain','welcome')}${btn('go',prefs.complete?'Back to app':'Skip tour','plain',prefs.complete?'help':'provider')}</div>
 <div class="tour-content"><div class="eyeline">${lessons.map(([,,n],i)=>btn('lesson',n,i===tourIndex?'selected':'',i,'aria-pressed="'+(i===tourIndex)+'"')).join('')}</div>
 <h1>${name}</h1><p>${text}</p></div>
 <div class="demo-wrap"><div id="tourPC"></div>${ic('lesson','RotateCcw','Replay example',tourIndex)}</div>
 <div class="tour-bottom">${btn('lesson',I('ArrowLeft')+'Back','plain',tourIndex-1)}
 <span>${tourIndex+1} / 3</span>
 ${btn('lesson',(tourIndex===2?(prefs.complete?'Done':'Set up Dew'):'Next')+next,'primary',tourIndex+1)}</div></div>`
}
function playTour(){const pc=$('#tourPC');putDesk(pc);unmount=demo(pc,tourIndex,null,false)}
function setupFrame(i,title,desc,body,action,button,disabled=false,filter=''){
 return `<section class="setup enter">
 <div class="setup-heading">${dots(i)}<h1>${title}</h1><p>${desc}</p>${filter}</div><div class="setup-main">
 <div class="options">${body}</div>
 <div class="footnote">${I('Info')}<span>Cloud planners may receive task text and permitted screen context. Voice stays on this PC.</span></div></div>
 <div class="setup-bottom">${btn('go',I('ArrowLeft')+'Back','plain',['welcome','provider','planner'][i])}
 ${btn('go','Set up later','plain later','home')}
 ${btn(action,button+next,'primary','',disabled?'disabled':'')}</div></section>`
}
const choice=(act,k,icon,main,sub,on)=>btn(act,icon+label(main,sub)+check(on),'option'+(on?' picked':''),k,`aria-pressed="${on}"`)
function provider(){
 return setupFrame(0,'How should Dew plan?','Connect a provider or run a model on this PC.',
 providers.map((p,i)=>choice('provider',i,logo(i),p.name,connected(i)?'Connected':p.method,chosen===i)).join(''),
 'connect-next',providers[chosen].vendor==='ollama'||connected(chosen)?'Continue':'Connect')
}
function planner(){
 const models=prefs.connections?.[providers[chosen].vendor]||[]
 return setupFrame(1,'Choose a planning model.','Dew checks screen support before use.',
 '<div id="model-results" aria-live="polite">'+modelResults()+'</div>',
 'plan-next','Continue',!models.length||!models[plan],
 '<div class="model-search"><input type="search" id="model-search" aria-label="Search models" placeholder="Search models" value="'+escapeText(modelSearch)+'">'+
 btn('clearModelSearch','Clear','secondary','','id="clear-model-search" '+(modelSearch?'':'disabled'))+'</div>'+
 '<small class="selected-model">Selected: '+escapeText(models[plan]||'None')+'</small>')
}
function speechSetup(){
 const ready=speech===2||installed(speech)
 return setupFrame(2,'How will you talk to Dew?','Choose a speech model for this PC. You can always type instead.',
 voices.map(([name,sub],i)=>choice('speech',i,badge(i===2?'Keyboard':'AudioLines'),name,i<2?speechDetail(i):sub,speech===i)).join('')+downloadProgress(),
 'finish',ready?'Finish setup':prefs.service.pending?'Preparing...':'Download & finish',!ready&&(prefs.service.pending||!!speechInfo(speech)?.issue))
}
function finish(){
 return `<div class="intro enter">
  <div class="intro-text"><div class="eyeline">${I('CircleCheck')} Setup complete</div>
  <h1>All <em>set.</em></h1><p>Open the floating bar to try your first task. ${prefs.voice===2?'Type a request to get started.':prefs.continuous?'Start the mic once and talk until you’re done.':'Start the mic or type a request.'}</p>
  <div class="start-actions">${btn('go','Go to dashboard'+next,'primary big','home')+btn('launch','Try the bar','plain')}</div></div>
  <div class="vista">${bubbles()}<div class="ripples"><i></i><i></i><i></i></div>${actorSlot('done')}
  <div class="ask-sample">${I('CheckCheck')}${activeName()}<span>·</span>${prefs.voice===2?'Typing':'Voice'}</div></div>
  <div class="intro-base">${btn('go',I('ArrowLeft')+'Review setup','plain','provider')}</div></div>`
}
function page(title,desc,body,extra=''){
 return `<section class="page enter"><div class="page-top"><div><h1>${title}</h1>${desc?'<p>'+desc+'</p>':''}</div>${extra}</div>${body}</section>`
}
const group=(title,body,action='')=>`<section class="block"><div class="group-title"><h2>${title}</h2>${action}</div><div class="group">${body}</div></section>`
const item=(title,sub,action,icon='')=>`<div class="setting">${icon}${label(title,sub)}${action}</div>`
const switcher=(k,title,sub)=>item(title,sub,btn('toggle','','switch',k,`role="switch" aria-label="${title}" aria-checked="${!!prefs[k]}"`))
const note=copy=>`<p class="note">${I('Info')}<span>${copy}</span></p>`
const linkRow=(to,name,desc,ico,tone='')=>btn('go',badge(ico,tone)+label(name,desc)+chev,'setting link-row',to)
const tryTasks=()=>`<section class="block"><div class="group-title"><h2>Try a task</h2>${btn('tour','Quick tour'+chev,'text-btn')}</div><div class="task-grid">${tasks.map((t,i)=>btn('example',`<span class="task-head">${badge(t.icon,['sky','violet','teal'][i])}${next}</span><strong>${t.name}</strong>`,'task-card',i)).join('')}</div></section>`
function homePage(){
 const ready=prefs.active!==null
 return page('Home','',`<div class="banner">
  <div class="banner-copy"><h2>${ready?'Dew is ready.':'Make Dew yours.'}</h2>
  <p>${ready?'Keep Dew nearby as you work. '+(prefs.voice===2?'Type a request to begin.':'Start the mic or type a request.'):'Choose who plans your tasks and how you want to talk to Dew.'}</p>
  ${btn(ready?'launch':'go',ready?I('PanelTop')+'Open floating bar':'Set up Dew'+next,'primary',ready?'':'provider')}</div>
  <div class="banner-art">${bubbles()}${actorSlot('story')}</div></div>
  ${tryTasks()}
  ${group('Your setup',linkRow('providers','Planning model',ready?providers[prefs.active].name+' · '+activeName():'Select a provider and model','Cpu')+linkRow('voice','Voice input',chosenVoice(),'AudioLines')+linkRow('memory','Memory',!account.email?'Sign in to save memories':prefs.remember?'On · '+account.notes.length+' saved':'Paused','Bookmark'))}`,btn('film',I('CirclePlay')+'Watch intro','subtle'))
}
function select(key,options,value,title,disabled=false){
 return `<div class="select-box"><select data-key="${key}" aria-label="${title}" ${disabled?'disabled':''}>${options.map((s,i)=>`<option value="${i}" ${i===value?'selected':''}>${s}</option>`).join('')}</select>${I('ChevronDown')}</div>`
}
function helpPage(){
 return page('Walkthrough','Get to know Dew at your own pace.',`<button class="movie" data-do="film"><img alt="" src="./media/cover.jpg"><span>${I('CirclePlay')}Meet Dew <small>1:00</small></span></button><button class="movie" data-do="film" data-id="setup"><img alt="" src="./media/walkthrough.jpg"><span>${I('CirclePlay')}Complete setup walkthrough <small>4:04</small></span></button>`+
 group('Get started',btn('tour',badge('CirclePlay')+label('Take the tour','Voice, memory and desktop actions')+chev,'setting link-row')+linkRow('provider','Set up Dew','Provider, planning model and voice','Settings2'))+tryTasks())
}
