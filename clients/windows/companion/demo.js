'use strict'
const tasks=[
 {name:'Tidy my downloads',icon:'Folder',command:'“Sort my downloads by type.”',progress:'Sorting six files',status:'Three folders ready',detail:'Dew grouped six files into Documents, Pictures and Music.',tips:'Ask by voice or type a request. Dew can sort a folder while you keep working.'},
 {name:'Set up my workspace',icon:'Columns2',command:'“Open my usual workspace.”',progress:'Recalling your layout',status:'Workspace ready',detail:'Dew remembered to put Calendar on the left and Notes on the right.',tips:'Say “Open my usual workspace.” Dew can reuse a layout you’ve asked it to remember.'},
 {name:'Draft a follow-up',icon:'Mail',command:'“Email Kai about our review.”',progress:'Writing a draft for Kai',status:'Ready for review',detail:'The draft is ready. You decide whether to send it.',tips:'Follow up in the same conversation. Review the draft and choose whether to send it.'}
]
const files=[['FileText','Brief.pdf'],['Image','Dew.png'],['FileMusic','Voice.wav'],['Image','Sun.jpg'],['FileText','Plan.docx'],['FileMusic','Intro.mp3']]
function fileRow([ic,name],i){return `<span class="item ${ic}" style="--n:${i}">${I(ic)}${name}</span>`}
function windowBox(cls,ic,name,body){return `<div class="window ${cls}"><div class="titlebar">${I(ic)}${name}<span>${I('Minimize')}${I('Maximize')}${I('X')}</span></div>${body}</div>`}
const filebox=windowBox('downloads','Folder','Downloads',`<div class="files">${files.map(fileRow).join('')}</div><div class="folders">${['Documents','Pictures','Music'].map((name,i)=>fileRow(['Folder',name],i)).join('')}</div>`)
const cal=windowBox('calendar','Calendar','Calendar',`<div class="sched"><strong>Monday</strong><div class="appointment">Design review<small>10:00 AM</small></div><div class="appointment">Lunch with Kai<small>12:30 PM</small></div></div>`)
const notes=windowBox('notes','SquarePen','Notes',`<div class="sched"><strong>Review notes</strong><p>✓ &nbsp; Check the new icons</p><p>✓ &nbsp; Review the intro</p><p>☐ &nbsp; Share with Kai</p></div>`)
const mail=windowBox('mail','Mail','New message',`<div class="letter"><div>To &nbsp; <b>Kai</b></div><div>Design review</div><p>Hi Kai,</p><p>Could you review the new icons and intro before Monday’s meeting?</p></div>`)
const appbar=`<div class="appbar">${I('Windows')}${I('Search')}${I('Folder')}${I('Mail')}${I('Calendar')}<img src="./media/dew.png" alt=""><span>${I('Wifi')}${I('Volume2')} 9:41</span></div>`
const desktopHTML=()=>`<div class="desk" data-phase="0"><div class="wall"></div><div class="windows">${filebox}</div><div class="hand">${I('MousePointer2')}</div><div class="mini">${pic('listening')}<span>Ready for a task</span><div class="voicebars">${bars()}</div></div>${appbar}</div>`
function putDesk(mount){mount.innerHTML=desktopHTML()}
function demo(mount,index,reply,walk=false){
 const desk=$('.desk',mount),data=tasks[index],windows=$('.windows',desk),mini=$('.mini',desk),timers=[]
 let ended=false
 const show=(state,label,icon)=>{mini.innerHTML=pic(state)+`<span>${label}</span>`+(icon?I(icon):`<div class="voicebars">${bars()}</div>`)}
 function later(ms,fn){timers.push(setTimeout(()=>{if(!ended)fn()},reduced.matches?0:ms))}
 desk.dataset.task=index;desk.dataset.phase=1;windows.innerHTML=[filebox,cal+notes,mail][index];show('hearing',data.command)
 reply?.('Dew is listening…')
 later(1250,()=>{desk.dataset.phase=2;show(index===1?'memory':'working',data.progress,index===1?'Bookmark':'LoaderCircle');reply?.(data.progress+'…')})
 later(2350,()=>{desk.dataset.phase=3})
 later(3530,()=>{
 desk.dataset.phase=4;show(index===2?'guide':'done',data.status,index===2?'Mail':'Check');reply?.(data.detail)
 if(index===2&&!walk){
 mini.innerHTML=pic('guide')+'<span>Send to Kai?</span><button class="accept">Send</button><button>Keep draft</button>'
 $$('button',mini).forEach((b,i)=>b.addEventListener('click',()=>{
   show('done',i?'Saved to drafts':'Sent in the demo','Check')
   if(!i)windows.innerHTML=`<div class="sent">${I('CheckCheck')} Message sent to Kai</div>`
   reply?.(i?'The sample message is in Drafts.':'Demo complete. No real email was sent.')
 }))
 }
 })
 return ()=>{ended=true;timers.forEach(clearTimeout)}
}
