(() => {
'use strict';
const $=id=>document.getElementById(id);
const terra=$('terra'),bar=$('bar'),drop=$('drop'),expand=$('expand'),editor=$('editor'),
 input=$('draft'),send=$('send'),mic=$('talk'),stop=$('stop'),reply=$('reply'),
 picker=$('options'),modeButton=$('mode'),targetButton=$('target'),gear=$('gear'),size=$('size');
$('mascot').src=document.querySelector('[rel=icon]').href;
const clamp=(n,low,high)=>Math.max(low,Math.min(n,high));
const icon=n=>icons[n]||'';
const wave='<span class="wave" aria-hidden="true"><i></i><i></i><i></i><i></i><i></i></span>';
const dots='<span class="dots" aria-hidden="true"><i></i><i></i><i></i></span>';
const spin='<span class="spin">'+icon('loader-circle')+'</span>';
const bridge=window.chrome.webview;
const post=(...args)=>bridge.postMessage([...args,state.account?.epoch??0]);
const host={startMove:()=>post('drag'),shift:(x,y)=>post('shift',Math.round(x),Math.round(y)),endMove:()=>post('end')};
const prefs={width:334,height:30};
let expanded=false, state={}, revision=0, previousMode=null;
function label(el,text){el.title=text;el.setAttribute('aria-label',text)}
function talk(){if(!mic.disabled)post('mic')}
function submit(){if(!send.disabled)post('send',input.value)}
function draft(){send.disabled=!state.idle||!input.value.trim();position()}
input.oninput=()=>{post('draft',input.value,++revision);draft()};
mic.onclick=talk;
stop.onclick=()=>post('stop');
stop.innerHTML=icon('square');
expand.onclick=()=>post('expand');
modeButton.onchange=()=>post('set-mode',Number(modeButton.value));
targetButton.onfocus=()=>post('targets');
targetButton.onchange=()=>post('set-target',targetButton.value);
const model=$('model'),source=$('source'),interrupt=$('interrupt'),theme=$('theme');
model.onfocus=()=>model.options[1].text='Whisper Large V3 Turbo';
model.onblur=()=>model.options[1].text='Whisper Turbo';
model.onchange=()=>post('model',model.value);
source.onchange=()=>post('cloud',source.value==='Cloud');
interrupt.onchange=()=>post('interrupt',interrupt.checked);
$('reset').onclick=resetSize;
$('allow').onclick=()=>post('allow');
theme.onchange=()=>document.documentElement.classList.toggle('dark',theme.checked);
$('exit').onclick=()=>post('exit');
const memory=$('memory'),email=$('email'),otp=$('otp'),accountSubmit=$('accountSubmit'),accountCancel=$('accountCancel');
function refreshNotes(){if(state.account?.email)post('notes','list')}
memory.ontoggle=()=>{if(!memory.open)otp.value='';else refreshNotes();position()};
$('reloadNotes').onclick=refreshNotes;
$('shortNote').onclick=()=>post('notes','short');
function decideNote(action){
 if(state.account?.proposal)post('notes',action,state.account.proposal.id);
}
$('skipNote').onclick=()=>decideNote('skip');
$('approveNote').onclick=()=>decideNote('approve');
function showNotes(a){
 const list=$('noteList');
 $('savedNotes').hidden=!a.email||a.retry;
 $('syncStatus').textContent=a.saving?'Syncing…':a.sync||(!a.notes.length?'No saved notes.':'Saved notes');
 $('shortNote').hidden=a.notes.some(n=>n.kind==='preference'&&n.topic_key==='reply_length');
 if(a.epoch!==state.account?.epoch||JSON.stringify(a.notes)!==JSON.stringify(state.account?.notes)){
  list.replaceChildren();
  for(const n of a.notes){
   const title=document.createElement('div'),body=document.createElement('textarea'),buttons=document.createElement('div');
   title.className='note';
   title.textContent=n.project_name?'Project · '+n.project_name:n.kind+' · '+n.topic_key.replaceAll('_',' ');
   body.value=n.body;body.rows=3;body.spellcheck=false;body.maxLength=n.project_name?900:300;
   body.setAttribute('aria-label',title.textContent);
   buttons.className='option';
   const save=document.createElement('button'),del=document.createElement('button');
   save.textContent='Save';
   save.onclick=()=>post('notes','edit',n.id,n.revision,body.value);
   del.textContent='Delete';
   del.onclick=()=>{
    if(del.textContent==='Confirm delete')post('notes','delete',n.id,n.revision);
    else del.textContent='Confirm delete';
   };
   del.onblur=()=>del.textContent='Delete';
   buttons.append(save,del);
   list.append(title,body,buttons);
  }
 }
 for(const button of $('savedNotes').querySelectorAll('button'))button.disabled=a.saving||a.retry;
}
function showAccount(a){
 $('accountLabel').textContent=a.email?'Signed in':'Guest';
 $('accountStatus').textContent=!a.configured?'Guest mode. Configure Supabase to sign in.':
  [a.email,a.message||(!a.email?'Sign in with email. Changing accounts starts a new chat.':'')].filter(Boolean).join(' · ');
 const login=a.configured&&!a.email&&!a.retry&&!a.clearFailed;
 email.hidden=!login||a.code;
 otp.hidden=!login||!a.code;
 email.disabled=otp.disabled=accountSubmit.disabled=a.pending;
 $('accountActions').hidden=!a.configured;
 accountSubmit.hidden=a.pending;
 accountSubmit.textContent=a.clearFailed?'Retry sign-out':a.retry?'Retry':a.email?'Sign out':a.code?'Verify code':'Send code';
 accountCancel.hidden=!a.pending&&!a.retry&&!a.code;
 accountCancel.textContent=a.retry||a.email||(a.pending&&!a.code)?'Sign out':a.pending?'Cancel':'Change email / resend';
}
accountSubmit.onclick=()=>{
 const a=state.account;
 if(a.retry||a.email||a.clearFailed)post('account',a.retry?'retry':'logout');
 else if(a.code){post('account','verify',otp.value);otp.value=''}
 else if(email.value.trim()&&email.reportValidity())post('account','otp',email.value.trim());
};
accountCancel.onclick=()=>{
 otp.value='';
 const a=state.account;
 post('account',a.code?'back':'logout');
};
for(const field of [email,otp])field.onkeydown=e=>{
 if(e.key==='Enter'&&!e.isComposing){e.preventDefault();accountSubmit.click()}
};
gear.onclick=()=>{picker.hidden=!picker.hidden;if(picker.hidden)otp.value='';else if(memory.open)refreshNotes();gear.setAttribute('aria-expanded',String(!picker.hidden));position()};
theme.checked=matchMedia('(prefers-color-scheme: dark)').matches;
theme.onchange();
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
  input.value=email.value=otp.value='';
 }
 showAccount(s.account);
 showNotes(s.account);
 $('memorySaved').hidden=!s.account.justSaved;
 const proposal=s.expanded&&!s.consent&&s.account.proposal;
 $('noteApproval').hidden=!proposal;
 $('approvalText').textContent=proposal?(proposal.project_name?'Project · '+proposal.project_name+'\n':'')+proposal.body:'';
 $('approvalInfo').textContent=proposal?'Save to Supabase for '+s.account.email+'? Dew may share this note with the selected model in future chats.':'';
 $('approveNote').disabled=s.account.saving;
 state=s;
 expanded=s.expanded;
 const live=['Listening','Hearing you'].includes(s.status);
 terra.dataset.voice=live?'live':s.status==='Paused'?'paused':'off';
 terra.dataset.stage=live?'hearing':s.status.toLowerCase();
 $('status').textContent=s.status==='Ready'?'Ask Dew':s.status;
 $('signal').innerHTML=live?wave:s.status==='Thinking'?dots:s.status==='Speaking'?icon('volume-2'):s.busy?spin:icon('mic');
 label(mic,s.micLabel);label(drop,s.micLabel+' · Drag to move');
 mic.disabled=!s.mic;
 stop.hidden=!s.busy&&!s.consent;label(stop,s.consent?'Decline':'Stop (Esc)');
 expand.disabled=!s.toggle;
 expand.setAttribute('aria-expanded',String(expanded));
 label(expand,expanded?'Collapse':'Type or change mode');
 editor.hidden=!expanded;
 bar.classList.toggle('open',expanded);
 if(!expanded||s.consent){picker.hidden=true;otp.value=''}
 gear.setAttribute('aria-expanded',String(!picker.hidden));
 $('field').hidden=s.consent;
 $('allow').hidden=!s.consent;
 input.disabled=!s.idle;
 if(s.revision===revision && input.value!==s.draft)input.value=s.draft;
 modeButton.value=String(s.mode);
 if(s.mode!==3 && s.mode!==previousMode)post('targets');
 previousMode=s.mode;
 if(s.mode===3)targetButton.replaceChildren(new Option(s.target,''));
 else if([...targetButton.options].some(option=>option.value===s.targetApp))targetButton.value=s.targetApp;
 label(targetButton,s.target);
 targetButton.disabled=!s.idle||s.mode===3;
 modeButton.disabled=!s.idle;
 model.disabled=source.disabled=interrupt.disabled=!s.settings;
 $('locked').hidden=!s.busy;
 model.value=s.model||'';
 source.value=s.cloud?'Cloud':'Local';
 interrupt.checked=s.interrupt;
 reply.textContent=s.reply;
 reply.hidden=!s.reply||!expanded;
 draft();
 if(focus)input.focus();
});
document.addEventListener('keydown',e=>{
 if(e.isComposing)return;
 if(e.ctrlKey&&e.code==='Space'){if(!e.repeat)talk()}
 else if(e.ctrlKey&&e.code==='KeyK'){if(!expanded)post('expand');else input.focus()}
 else if(e.key==='Escape'){
  if(!$('noteApproval').hidden)decideNote('skip');
  else if(!picker.hidden){picker.hidden=true;otp.value='';gear.setAttribute('aria-expanded','false');position()}
  else if(state.busy)post('stop');
  else if(expanded)post('expand');
 }else if(e.key==='Enter'&&e.target===input&&!e.shiftKey)submit();
 else return;
 e.preventDefault();
});
send.onclick=submit;
function resetSize(){prefs.width=334;prefs.height=30;position()}
// The droplet stays anchored as the panel changes width or height.
let frame=0,lastSize='',dragged=false;
const pad=12;
function bounds(){
 return [screen.availWidth-2*pad,screen.availHeight-2*pad];
}
function position(){
 if(!frame)frame=requestAnimationFrame(place);
}
function place(){
 frame=0;
 const [available,room]=bounds();
 const panelWidth=clamp(Number(prefs.width)||334,Math.min(254,available),Math.min(600,available));
 terra.style.maxHeight=Math.max(90,room)+'px';
 terra.classList.toggle('narrow',panelWidth<303);
 bar.style.width=expanded?panelWidth+'px':'auto';
 bar.style.maxWidth=available+'px';
 reply.style.width=reply.classList.contains('caption')&&!expanded?'max-content':(expanded?panelWidth:Math.min(300,available))+'px';
 reply.style.maxWidth=(expanded?panelWidth:Math.min(available,308))+'px';
 if(expanded){
  input.style.height='30px';
  input.style.height=clamp(Math.max(Number(prefs.height)||30,input.scrollHeight),30,Math.min(202,Math.max(30,room-165)))+'px';
 }
 // Avoid stale widths when closing or replacing a caption.
 terra.style.width='max-content';
 terra.style.maxWidth=available+'px';
 terra.classList.toggle('scroll',terra.scrollHeight>room+1);
 const w=Math.ceil(terra.getBoundingClientRect().width),h=terra.offsetHeight;
 terra.style.left=terra.style.top=pad+'px';
 const boxes=[drop,bar,reply].filter(el=>!el.hidden).map(el=>{
  const r=el.getBoundingClientRect();
  return [r.left,r.top,r.right,r.bottom].map(Math.round);
 });
 const sig=JSON.stringify(boxes);
 if(lastSize!==sig){lastSize=sig;post('fit',w+2*pad,h+2*pad,boxes)}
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
    prefs.width=clamp(initialWidth+dx*2,254,Math.min(600,w));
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
   prefs.width=clamp(bar.offsetWidth+dx,254,Math.min(600,bounds()[0]));
   prefs.height=clamp(input.offsetHeight+dy,30,Math.min(202,bounds()[1]-160));
  }else{host.startMove();host.shift(dx,dy);host.endMove()}

  position();
 });
}
startDrag(drop,false);startDrag(size,true);
drop.onclick=e=>{if(!e.detail||!dragged)talk()};
size.onclick=e=>{if(!e.detail)resetSize()};
size.ondblclick=resetSize;
window.addEventListener('resize',position);
post('ready');
})();
