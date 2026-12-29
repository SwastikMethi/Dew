(() => {
'use strict';
const $=id=>document.getElementById(id);
const terra=$('terra'),bar=$('bar'),drop=$('drop'),expand=$('expand'),editor=$('editor'),
 input=$('draft'),send=$('send'),mic=$('talk'),stop=$('stop'),reply=$('reply'),
 picker=$('options'),modeSelect=$('mode'),targetButton=$('target'),gear=$('gear'),size=$('size');

const clamp=(n,low,high)=>Math.max(low,Math.min(n,high));
const icon=n=>icons[n]||'';
const wave='<span class="voicebars" aria-hidden="true">'+[.28,.58,.9,.43,.79,.98,.57,.31,.68,.36,.21].map((h,i)=>'<b style="--a:'+h*100+'%;--t:'+(-(i*11%17)*.13)+'s"></b>').join('')+'</span>';
const dots='<span class="dots" aria-hidden="true"><i></i><i></i><i></i></span>';
const spin='<span class="spin">'+icon('loader-circle')+'</span>';
const bridge=window.chrome.webview;
const post=(...args)=>bridge.postMessage([...args,state.account?.epoch??0]);
const host={startMove:()=>post('drag'),shift:(x,y)=>post('shift',Math.round(x),Math.round(y)),endMove:()=>post('end')};
const prefs={width:400,height:30};
let soundContext;
function sound(up=true){
 if(!state.sound)return
 try{
  soundContext ||= new AudioContext()
  soundContext.resume()
  const c=soundContext,t=c.currentTime
  ;(up?[740,988]:[988,659]).forEach((hz,i)=>{
   const osc=c.createOscillator(),gain=c.createGain(),start=t+i*.081
   osc.frequency.value=hz
   gain.gain.setValueAtTime(0,start)
   gain.gain.linearRampToValueAtTime(.038,start+.013)
   gain.gain.exponentialRampToValueAtTime(.0001,start+.36)
   osc.connect(gain).connect(c.destination);osc.start(start);osc.stop(start+.37)
  })
 }catch{}
}
let expanded=false, state={}, revision=0, previousMode=null;
function label(el,text){el.title=text;el.setAttribute('aria-label',text)}
function decide(e,choice){
 if(!e?.isTrusted||!state.approval)return;
 post('decision',state.approval.id,choice,e.detail===0);
}
function talk(e){if(state.approval)return decide(e,'mic');if(!mic.disabled){if(!state.model&&!state.mic)gear.click();else post('mic')}}
function submit(){if(!send.disabled)post('send',input.value)}
function draft(){send.disabled=!state.idle||!input.value.trim();position()}
const activity=window.BroadcastChannel && new BroadcastChannel('dew-mascot');
let lastTyping=-Infinity,reaction;
function react(angle){
 if(reducedMotion.matches||state.speaking||state.busy||state.approval||state.status==='Hearing you')return;
 reaction?.cancel();
 reaction=$('mascot').animate([{transform:'none'},{transform:'rotate('+angle+'deg) translateY(2px)',offset:.32},{transform:'none'}],{duration:520,easing:'ease-in-out'});
}
input.oninput=()=>{
 post('draft',input.value,++revision);draft();
 const t=performance.now();
 if(t-lastTyping<400)return;
 lastTyping=t;
 activity?.postMessage('typing');
 react(9);
};
document.addEventListener('click',e=>{if(e.target.closest('button'))react(-6)});
mic.onclick=talk;
gear.innerHTML=icon('settings-2');
$('hide').innerHTML=icon('minus');
$('hide').onclick=()=>post('hide');
$('manage').onclick=()=>post('companion');
$('showTranscript').onchange=e=>post('transcript',e.target.checked);
stop.onclick=()=>post('stop');
stop.innerHTML=icon('square')+'<span>Stop</span>';
$('stopListening').onclick=stop.onclick;
$('decline').onclick=e=>state.approval?decide(e,'deny'):stop.onclick();
document.addEventListener('pointerdown',e=>{
 if(state.approval&&!e.target.closest('#allow,#decline,#talk,#stop'))decide(e,'cancel');
});
$('setup').onclick=$('manage').onclick;
expand.onclick=()=>post('expand');
modeSelect.onchange=()=>post('set-mode',Number(modeSelect.value));
for(const select of document.querySelectorAll('.option select')){
 const box=document.createElement('span');
 box.className='select-box';
 select.replaceWith(box);
 box.append(select);
 box.insertAdjacentHTML('beforeend',icon('chevron-down'));
}
targetButton.onfocus=()=>post('targets');
targetButton.onchange=()=>post('set-target',targetButton.value);
const model=$('model'),interrupt=$('interrupt'),theme=$('theme');
model.onfocus=()=>model.options[1].text='Whisper Large V3 Turbo';
model.onblur=()=>model.options[1].text='Whisper Turbo';
model.onchange=()=>post('model',model.value);
let candidate=null;
const catalog=data=>data.connections||data.verified||{};
function selectPlanner(vendor,model){
 const data=state.planners
 if((data.verified[vendor]||[]).includes(model)){
  candidate=null
  post('use',vendor,model)
 }else{
  candidate={vendor,model,revision:data.revision,epoch:state.account.epoch}
  planners(state)
  position()
 }
}
$('provider').onchange=e=>{
 const vendor=e.target.value,data=state.planners
 selectPlanner(vendor,data.verified[vendor]?.[0]||catalog(data)[vendor][0])
};
$('reasoning').onchange=e=>selectPlanner($('provider').value,e.target.value);
$('confirmModel').onclick=()=>{
 if(!candidate)return
 const {vendor,model,revision}=candidate
 post('test-model',vendor,catalog(state.planners)[vendor].indexOf(model),model,revision)
 $('confirmModel').disabled=true
};
$('cancelModel').onclick=()=>{
 if(state.planners.testing)post('cancel-test',state.planners.revision)
 candidate=null
 planners(state)
 position()
};
function planners(s){
 const data=s.planners||{},list=catalog(data),vendors=Object.keys(list).filter(v=>list[v].length),active=data.active||[]
 if(candidate&&(candidate.revision!==data.revision||candidate.epoch!==s.account.epoch||s.busy||data.pending))candidate=null
 const vendor=candidate?.vendor||active[0]||(vendors.length===1?vendors[0]:'')
 const model=candidate?.model||active[1],models=list[vendor]||[],locked=!!(s.busy||data.pending)
 $('providers').hidden=vendors.length<2
 $('setup').hidden=vendors.length>0
 $('provider').replaceChildren(...vendors.map(v=>new Option(v,v,false,v===vendor)))
 if(!vendor)$('provider').selectedIndex=-1
 $('reasoning').replaceChildren(...(models.length?models:[vendors.length?'Choose provider':'No provider']).map(m=>new Option(m,m,false,m===model)))
 if(models.length&&!model)$('reasoning').selectedIndex=-1
 $('reasoning').disabled=!models.length||locked
 $('provider').disabled=locked
 $('modelCheck').hidden=!candidate&&!data.testing&&!data.error
 $('modelProgress').hidden=!data.testing
 $('confirmModel').hidden=!candidate
 $('confirmModel').disabled=locked
 $('cancelModel').hidden=!candidate&&!data.testing
 const cost=['chatgpt','ollama'].includes(vendor)?'':' API charges may apply.'
 $('modelMessage').textContent=data.testing?'Testing screen support':candidate?
  'Test '+model+' with '+(data.destinations?.[vendor]||vendor)+' using a generated image? No desktop data is sent.'+cost:data.error||''
}
interrupt.onchange=()=>post('interrupt',interrupt.checked);
$('reset').onclick=resetSize;
$('always').onclick=e=>{if(state.consent&&!state.approval)post('always',e.isTrusted)};
$('allow').onclick=e=>state.approval?decide(e,'approve'):post('allow');
theme.onchange=()=>{
 document.documentElement.classList.toggle('dark',theme.checked);
 bar.dataset.theme=theme.checked?'dark':'light';
 theme.innerHTML=icon(theme.checked?'sun':'moon');
 label(theme,theme.checked?'Switch to light theme':'Switch to dark theme');
};
theme.onclick=()=>{theme.checked=!theme.checked;theme.onchange()};
$('exit').onclick=()=>post('exit');
function decideNote(action){
 if(state.account?.proposal)post('notes',action,state.account.proposal.id,$('oldNote').selectedIndex);
}
$('skipNote').onclick=()=>decideNote('skip');
$('keepBoth').onclick=()=>decideNote('both');
$('keepOld').onclick=()=>decideNote('old');
$('approveNote').onclick=()=>decideNote('approve');
let optionsRequested=false;
gear.onclick=()=>{
 if(!expanded){optionsRequested=true;post('expand');return}
 picker.hidden=!picker.hidden;
 if(!picker.hidden&&state.account?.email)post('notes','list');
 gear.setAttribute('aria-expanded',String(!picker.hidden));
 position()
};
$('closeOptions').innerHTML=icon('x');
$('closeOptions').onclick=()=>{gear.click();input.focus()};
theme.checked=matchMedia('(prefers-color-scheme: dark)').matches;
theme.onchange();
const reducedMotion=matchMedia('(prefers-reduced-motion: reduce)');
let pose;
function updateMascot(){
 if(!pose)return;
 if(reducedMotion.matches||pose==='speaking'||pose==='hearing'||state.busy||state.approval)reaction?.cancel();
 const src='media/'+pose+(reducedMotion.matches?'-still':'')+'.webp';
 if($('mascot').getAttribute('src')!==src)$('mascot').src=src;
}
reducedMotion.addEventListener('change',updateMascot);
const feedbackPanel=$('bar-feedback'),feedbackSend=$('feedback-send');
const feedbackCodes={'policy-block':'Policy block','verification-expired':'Verification expired','key-changed':'Key changed',network:'Connection failed',unavailable:'Service unavailable',unknown:'Unknown error'};
feedbackSend.onclick=e=>{
 if(!e.isTrusted||!state.feedback)return;
 feedbackSend.disabled=true;
 feedbackSend.textContent='Sending…';
 post('feedback','send',state.feedback.id);
};
$('feedback-dismiss').onclick=e=>{if(e.isTrusted&&state.feedback)post('feedback','dismiss',state.feedback.id)};
$('feedback-form').onclick=e=>{if(e.isTrusted)post('feedback-form')};
$('feedback-logs').onclick=e=>{if(e.isTrusted)post('feedback-logs')};
bridge.addEventListener('message',({data:s})=>{
 if(Array.isArray(s.targets)){
  if(!state.idle||state.mode===3)return;
  const old=state.targetApp||'';
  targetButton.replaceChildren(new Option('Choose app',''),...s.targets.map(name=>new Option(name,name)));
  targetButton.value=s.targets.includes(old)?old:'';
  return;
 }
 const focus=s.expanded&&!expanded&&s.idle;
 if(state.account?.epoch!==s.account.epoch){
  revision=s.revision;
  input.value='';
 }
 const a=s.account;
 $('noteList').textContent=!a.email?'Sign in and enable memories in the Dew companion app.':a.paused?'Memory paused.':a.retry?'Sync unavailable.':a.notes.slice(0,3).map(r=>r.body).join('\n')||a.sync||'No saved memories.';
 $('showTranscript').checked=s.showTranscript;
 $('transcript').textContent=s.showTranscript?s.transcript:'';
 $('transcript').hidden=!s.showTranscript||!s.transcript||s.consent||s.approval||!s.expanded;
 $('memorySaved').hidden=!s.account.justSaved;
 const proposal=s.expanded&&!s.consent&&!s.approval&&s.account.proposal;
 $('noteApproval').hidden=!proposal;
 const choices=$('oldNote');
 if(proposal?.id!==choices.dataset.id){
  choices.replaceChildren(...(proposal?.old||[]).map(t=>new Option(t,t)));
  choices.dataset.id=proposal?.id||'';
 }
 choices.hidden=!(proposal?.old?.length>1);
 $('keepOld').hidden=!proposal?.saved;
 $('keepBoth').hidden=!proposal?.old;
 $('approveNote').textContent=proposal?.saved?'Keep second only':proposal?.old?'Replace':'Save';
 const showNotes=()=>{ $('approvalText').textContent=proposal?(proposal.old?'First · '+choices.value+'\nSecond · ':proposal.project_name?'Project · '+proposal.project_name+'\n':'')+proposal.body:''; };
 choices.onchange=showNotes;
 showNotes();
 $('approvalInfo').textContent=proposal?.saved?'Both are saved. Keeping one deletes the other.':proposal?'Save to Supabase for '+s.account.email+'? Dew may share this note with the selected model in future chats.':'';
 $('approveNote').disabled=s.account.saving;
 if(JSON.stringify(s.planners)!==JSON.stringify(state.planners)||s.busy!==state.busy||!state.account)planners(s);
 if(state.listening!==undefined && state.listening!==s.listening)sound(s.listening);
 const previous=state;
 state=s;
 expanded=s.expanded;
 const live=!s.approval&&(s.listening||['Listening','Hearing you'].includes(s.status));
 terra.dataset.voice=live?'live':s.status==='Paused'?'paused':'off';
 terra.dataset.stage=live?'hearing':s.status.toLowerCase();
 $('status').textContent=s.status;
 $('scope').textContent=modeSelect.options[s.mode].text+' · '+s.target;
 if(previous.status!==s.status||previous.busy!==s.busy||previous.listening!==s.listening)$('meter').innerHTML=live?wave:s.status==='Thinking'?dots:s.busy&&s.status!=='Working'?spin:'';
 if(previous.status!==s.status||previous.model!==s.model||previous.listening!==s.listening)$('signal').innerHTML=icon(live?'mic':s.model?'mic-off':'keyboard');
 mic.classList.toggle('hot',live);
 pose=s.speaking?'speaking':live?(s.status==='Hearing you'?'hearing':'listening'):s.consent?'guide':s.busy?'working':s.status==='Done'?'done':'memory';
 updateMascot();
 if(previous.expanded!==expanded)expand.innerHTML=icon(expanded?'chevron-down':'keyboard');
 gear.disabled=!s.toggle||s.consent;
 if(optionsRequested&&expanded){optionsRequested=false;picker.hidden=false;if(a.email)post('notes','list');}
 label(mic,s.micLabel);label(drop,s.micLabel+' · Drag to move');
 mic.disabled=!s.mic&&(!!s.model||!s.settings);
 if(!s.model&&!s.mic&&s.settings)label(mic,'Voice settings');
 stop.hidden=!s.busy||s.consent||live;
 $('stopListening').hidden=!live;
 stop.classList.toggle('compact',!!s.toggle);
 gear.hidden=expand.hidden=!!s.approval||s.consent||(s.busy&&!s.toggle);
 label(stop,'Stop (Esc)');
 expand.disabled=!s.toggle;
 expand.setAttribute('aria-expanded',String(expanded));
 label(expand,expanded?'Collapse':'Type or change mode');
 editor.hidden=!expanded;
 bar.classList.toggle('open',expanded);
 if(!expanded||s.consent||gear.hidden)picker.hidden=true;
 if(!expanded||s.consent!==previous.consent)bar.scrollTop=0;
 gear.setAttribute('aria-expanded',String(!picker.hidden));
 $('field').hidden=!!s.approval||s.consent||(s.busy&&!s.toggle);
 $('review').hidden=!s.consent&&!s.approval;
 $('decline').textContent=s.approval?'Deny':'Decline';
 $('always').hidden=!s.consent||!!s.approval;
 if(s.consent&&!previous.consent)$('decline').focus({preventScroll:true});
 $('allow').textContent=s.approval?'Approve once':'Allow once';
 if(s.approval){
  mic.disabled=false;
  mic.classList.toggle('hot',s.approval.active);
  label(mic,s.approval.active?'Mute microphone':'Start microphone for approval');
  label(drop,mic.getAttribute('aria-label'));
  stop.hidden=false;
  if(previous.approval?.id!==s.approval.id)$('decline').focus({preventScroll:true});
 }
 input.disabled=!s.idle;
 if(typeof s.draft==='string' && s.revision===revision && input.value!==s.draft)input.value=s.draft;
 if(previous.mode!==s.mode)$('modeDetail').textContent=['See the plan before any changes.','Follow the steps yourself.','Run the task in one app.','Let Dew work across your screen.'][s.mode];
 modeSelect.value=String(s.mode);
 modeSelect.disabled=!s.idle||s.consent;
 if(s.mode!==3 && s.mode!==previousMode)post('targets');
 previousMode=s.mode;
 if(s.mode===3&&(previous.mode!==3||previous.target!==s.target))targetButton.replaceChildren(new Option(s.target,''));
 else if([...targetButton.options].some(option=>option.value===s.targetApp))targetButton.value=s.targetApp;
 targetButton.title=s.target;
 targetButton.disabled=!s.idle||s.consent||s.mode===3;

 model.disabled=!s.settings;
 for(let i=0;i<2;i++)model.options[i+1].disabled=!s.recognizers?.[i]&&s.model!==model.options[i+1].value;
 $('locked').hidden=!s.busy;
 model.value=s.model||'';
 interrupt.checked=s.interrupt;
 reply.textContent=s.reply;
 reply.hidden=!s.reply||!expanded;
 feedbackPanel.hidden=!s.feedback||!expanded||!!s.approval;
 if(s.feedback){
  const {version,operation,code,state:delivery}=s.feedback;
  $('feedback-summary').textContent='Dew '+version+' · '+({task:'Task',provider:'Provider',speech:'Speech',account:'Dew account',memory:'Memory'}[operation]||'Dew')+' · '+feedbackCodes[code];
  feedbackSend.disabled=delivery==='sending'||delivery==='sent';
  feedbackSend.textContent={ready:'Send feedback',sending:'Sending…',sent:'Feedback sent',retry:'Retry feedback'}[delivery];
 }
 draft();
 if(focus&&!s.approval)(picker.hidden?input:$('closeOptions')).focus({preventScroll:true});
});
document.addEventListener('keydown',e=>{
 if(e.isComposing)return;
 if(e.ctrlKey&&e.code==='KeyK'){if(!expanded)post('expand');else {if(!picker.hidden)gear.click();input.focus()}}
 else if(e.key==='Escape'){
  if(!$('noteApproval').hidden)decideNote('skip');
  else if(!picker.hidden){picker.hidden=true;gear.setAttribute('aria-expanded','false');position()}
  else if(state.busy)post('stop');
  else if(expanded)post('expand');
 }else if(e.key==='Enter'&&e.target===input&&!e.shiftKey)submit();
 else return;
 e.preventDefault();
});
send.onclick=submit;
function resetSize(){prefs.width=400;prefs.height=30;position()}
// The droplet stays anchored as the panel changes width or height.
let frame=0,lastSize='',dragged=false;
const pad=12;
function bounds(){
 return [screen.availWidth-2*pad,screen.availHeight-2*pad];
}
function position(){
 if(state.account&&!frame)frame=requestAnimationFrame(place);
}
function place(){
 frame=0;
 const [available,room]=bounds();
 const panelWidth=clamp(Number(prefs.width)||400,Math.min(300,available),Math.min(600,available));
 bar.style.maxHeight=Math.max(90,room)+'px';
 terra.classList.toggle('narrow',panelWidth<368);
 bar.style.width=panelWidth+'px';
 bar.style.maxWidth=available+'px';
 if(expanded&&picker.hidden&&!$('field').hidden){
  input.style.height='30px';
  input.style.height=clamp(Math.max(Number(prefs.height)||30,input.scrollHeight),30,Math.min(202,Math.max(30,room-165)))+'px';
 }
 terra.style.width=panelWidth+'px';
 const w=bar.offsetWidth,h=bar.offsetHeight;
 terra.style.left=terra.style.top=pad+'px';
 const sig=w+','+h;
 if(lastSize!==sig){lastSize=sig;post('fit',w+2*pad,h+2*pad);}
}
function startDrag(node,resize){
 node.addEventListener('pointerdown',e=>{
  if(e.button!==0||!e.isPrimary)return;
  const startX=e.screenX,startY=e.screenY,initialWidth=bar.offsetWidth,initialHeight=input.offsetHeight;

  dragged=false;
  node.setPointerCapture(e.pointerId);
  if(!resize)host.startMove();
  const move=evt=>{
   const dx=evt.screenX-startX,dy=evt.screenY-startY;
   if(!dragged&&Math.abs(dx)+Math.abs(dy)<4)return;
   dragged=true;
   if(resize){
    const [w,h]=bounds();
    prefs.width=clamp(initialWidth+dx*2,300,Math.min(600,w));
    prefs.height=clamp(initialHeight+dy,30,Math.min(202,h-160));
    position();
   }else host.shift(dx,dy);

  };
  const done=()=>{
   node.removeEventListener('pointermove',move);
   node.removeEventListener('lostpointercapture',done);
   if(!resize)host.endMove();
   
  };
  node.addEventListener('pointermove',move);
  node.addEventListener('lostpointercapture',done);
 });
 node.addEventListener('keydown',e=>{
  const step=e.shiftKey?32:10;
  const dx=((e.key==='ArrowRight')-(e.key==='ArrowLeft'))*step;
  const dy=((e.key==='ArrowDown')-(e.key==='ArrowUp'))*step;
  if(!dx&&!dy)return;
  e.preventDefault();
  if(resize){
   prefs.width=clamp(bar.offsetWidth+dx,300,Math.min(600,bounds()[0]));
   prefs.height=clamp(input.offsetHeight+dy,30,Math.min(202,bounds()[1]-160));
  }else{host.startMove();host.shift(dx,dy);host.endMove()}

  position();
 });
}
for(const el of document.querySelectorAll('[data-drag]'))startDrag(el,false);startDrag(size,true);

size.onclick=e=>{if(!e.detail)resetSize()};
size.ondblclick=resetSize;
new ResizeObserver(position).observe(bar);
window.addEventListener('resize',position);
post('ready');
})();
