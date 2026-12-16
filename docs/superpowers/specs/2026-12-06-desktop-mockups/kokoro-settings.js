// Shared by the standalone study and the desktop settings dialog.
const KokoroSettings=(()=>{
const designs={
  Heart:['000000000','011000110','111101111','111111111','111111111','011111110','001111100','000111000','000010000'],
  Sprout:['000001111','000011110','110011100','111011000','011110000','000010000','000010000','000111000','001111100'],
  Cat:['100000001','110000011','111111111','111111111','110111011','110111011','111101111','011111110','001111100'],
  Sun:['000010000','010000010','000111000','001111100','101111101','001111100','000111000','010000010','000010000']
}
const inks={Vermilion:'#a43b29',Pine:'#365f46',Indigo:'#345581',Plum:'#764468',Charcoal:'#393b39'}
const defaults={assistant:'Kokoro',user:'Jeff',tone:'Friendly',detail:'Balanced',ink:'Vermilion',pixels:designs.Heart.join('')}
function icon(bits,size){
  const svg=document.createElementNS('http://www.w3.org/2000/svg','svg')
  svg.setAttribute('viewBox','0 0 9 9')
  svg.setAttribute('width',size)
  svg.setAttribute('height',size)
  svg.setAttribute('fill','var(--color)')
  svg.setAttribute('shape-rendering','crispEdges')
  const path=document.createElementNS(svg.namespaceURI,'path')
  path.setAttribute('d',Array.from(bits,(b,i)=>b==='1'?'M'+i%9+' '+Math.floor(i/9)+'h1v1h-1Z':'').join(''))
  svg.append(path)
  return svg
}
function format(draft,short,more,steps,greet=true){
  const user=draft.user.trim()
  const greeting=!greet||draft.tone==='Direct'?'':draft.tone==='Formal'?'Hello':'Hey'
  const intro=greeting?greeting+(user?', '+user:'')+(draft.tone==='Formal'?'. ':'! '):''
  return intro+short+(draft.detail==='Brief'?'':draft.detail==='Balanced'?' '+more:
    '\n'+steps.map((text,i)=>(i+1)+'. '+text).join('\n'))
}
function mount(host,onApply){
  const view=host.attachShadow({mode:'open'})
  view.innerHTML=`<link rel="stylesheet" href="sumi.css">
<style>
.screen{width:100%;height:100dvh;min-height:470px;display:grid;place-items:center;padding:12px 10px 42px}
.win{position:relative;width:min(865px,100%);max-height:100%;min-height:0}
button,input,select{font:inherit;color:inherit;border:0}
button{cursor:pointer;padding:4px 9px}
button:active,.chosen{background:var(--face-pressed);box-shadow:inset 1px 1px var(--outline),inset -1px -1px var(--bevel-light)}
button:focus-visible,input:focus-visible,select:focus-visible{outline:2px solid var(--seal);outline-offset:1px}
button:disabled{color:var(--ink-dim);cursor:default}
input,select{background:#ecebe6;padding:5px 8px;min-width:0;width:100%}
main{overflow:auto;min-height:0;padding:4px 12px 12px}
.columns{display:grid;grid-template-columns:1fr 1.04fr;gap:14px}
section{min-width:0}
.grp{padding:16px 13px 13px;margin-top:18px}
.lg{font-weight:600}
.line{display:flex;align-items:center;gap:7px;flex-wrap:wrap}
.end{margin-left:auto}
label{display:grid;grid-template-columns:115px 1fr;align-items:center;gap:6px;margin-bottom:8px}
p{color:var(--title-inactive-text);line-height:1.5}
#pixels{display:grid;grid-template-columns:repeat(9,1fr);width:144px;height:144px;gap:1px;padding:2px;background:#a4a39d;touch-action:none}
#pixels button{padding:0;background:#ebeae4;box-shadow:none}
#pixels button[aria-pressed=true]{background:var(--color)}
#pixels button:hover{outline:1px solid var(--ink);z-index:1}
#presets button{padding:5px;line-height:0}
#colors button{padding:4px}
#colors i{display:block;width:17px;height:17px}
#colors .chosen,#presets .chosen{outline:1px solid var(--outline)}
#drawing{display:flex;gap:16px;align-items:center}
#drawing .line{margin:5px 0 11px}
svg{display:block;flex:none}
.preview{display:flex;flex-direction:column}
#sample{flex:1;background:var(--desk);padding:10px;display:flex;flex-direction:column;margin-top:10px;min-height:190px}
#panel{background:var(--face);padding:4px;box-shadow:0 3px 4px #0004;flex:1;display:flex;flex-direction:column}
#log{background:var(--paper);padding:13px;font-size:14px;line-height:1.45;overflow-wrap:anywhere;flex:1;display:flex;flex-direction:column;justify-content:flex-end}
#reply{white-space:pre-line}
#identity{color:var(--color);margin:12px 0 3px;max-width:100%;overflow-wrap:anywhere}
#prompt{margin-top:5px;background:#ecebe6;padding:6px 9px;color:var(--ink-dim)}
#personal{display:flex;flex-direction:column}
#personal .preview{flex:1}
footer{padding:6px 12px 10px}
#status{max-width:100%;overflow-wrap:anywhere}
.title button{color:var(--ink);padding:0 6px}
[hidden]{display:none!important}
@media(max-width:720px){
.columns{grid-template-columns:1fr;gap:0}
.screen{padding:5px 4px 36px}
main{padding:0 5px 7px}
#drawing{gap:9px}
#pixels{width:117px;height:117px;flex:none}
.clock{display:none}
}

:host(.embedded) .screen{height:min(650px,95dvh);min-height:0;padding:0;background:transparent}
:host(.embedded) .win{width:100%}
:host(.embedded) .bar{display:none}
</style>
<div class="screen">
<div class="win active" id="settings">
<div class="title"><i class="sq"></i>Settings — Personal assistant
<button id="close" class="end raised" aria-label="Minimize">_</button></div>
<main>
<div class="columns">
<section>
<div class="grp"><span class="lg">Names</span>
<label>Assistant name<input class="sunken" id="assistant" maxlength="24" placeholder="Kokoro" autocomplete="off"></label>
<label>Call me<input class="sunken" id="user" maxlength="24" placeholder="Leave blank to omit" autocomplete="off"></label>
<p>Kokoro is the default. Pick a name that feels at home on your desktop.</p>
</div>
<div class="grp"><span class="lg">Personal seal</span>
<div id="drawing">
<div id="pixels" class="sunken" role="group" aria-label="Draw a seal"></div>
<div>Start with a design
<div id="presets" class="line"></div>
Ink
<div id="colors" class="line"></div>
<button class="raised" id="clear">Clear</button>
<button class="raised" id="undo">Undo</button>
</div></div>
<p style="margin-top:10px">Click or drag on the grid to draw. Start on a filled square to erase.</p>
</div>
</section>
<section id="personal">
<div class="grp"><span class="lg">Conversation</span>
<label>Tone<select class="sunken" id="tone"><option>Friendly</option><option>Direct</option><option>Formal</option></select></label>
<label>Detail<select class="sunken" id="detail"><option>Brief</option><option>Balanced</option><option>Step by step</option></select></label>
<p>Try a different style in the preview below.</p>
</div>
<div class="grp preview"><span class="lg">Live preview</span>
<select id="example" class="sunken" aria-label="Example conversation"><option>Returning to a project</option><option>Understanding a Rust error</option><option>Checking two invoices</option></select>
<div id="sample" class="sunken"><div id="panel">
<div id="log" class="sunken" aria-live="polite">
<b>You</b><div id="question"></div>
<div class="line" id="identity"><span id="seal"></span><b id="name"></b></div>
<div id="reply"></div>
</div>
<div id="prompt" class="sunken">Ask a follow-up…</div>
</div></div>
</div>
</section>
</div>
</main>
<footer class="line">
<button class="btn raised" id="defaults">Restore defaults</button>
<span id="status" role="status">Preview only · This tab</span>
<button class="btn raised end" id="revert">Revert</button>
<button class="btn raised" id="apply">Apply</button>
</footer>
</div>
<div class="bar"><span class="bbtn start raised"><img src="logo/sumi-logo-16.svg" width="16" alt="">Sumi</span>
<button id="open" class="bbtn on">Settings — Personal assistant</button>
<span class="clock sunken end">jeff · Wed 16 Dec · 14:02</span></div>
</div>
`
const $=id=>view.getElementById(id)
const fields=['assistant','user','tone','detail']
let saved={...defaults},draft={...saved},undo=[],stroke=null
const examples=[
  ['Where was I?', 'You were fixing a build error in Notes.', 'The last build stopped at line 4 of main.rs.',
   ['Open src/main.rs.','Check how line 3 passes title to print_title.','Run the build again after the edit.']],
  ['Why did the build fail?', 'Line 3 moved title into print_title.', 'Line 4 tries to use it again. The function can borrow the text instead.',
   ['Pass &title on line 3.','Change the parameter to text: &str.','Run cargo build again.']],
  ['What did we spend before tax?', 'The two invoices total €100 before VAT.', 'That’s €70 for paper and €30 for ink.',
   ['North Paper billed €84.70 including VAT.','Studio Ink billed €36.30 including VAT.','Subtract €21 VAT from €121 to get €100.']]
]
function render(){
  host.style.setProperty('--color',inks[draft.ink])
  $('seal').replaceChildren(icon(draft.pixels,18))
  $('name').textContent=draft.assistant.trim()||'Kokoro'
  const [question,short,more,steps]=examples[$('example').selectedIndex]
  $('question').textContent=question
  $('reply').textContent=format(draft,short,more,steps)
  for(const [i,cell] of Array.from($('pixels').children).entries())
    cell.setAttribute('aria-pressed',draft.pixels[i]==='1')
  for(const b of view.querySelectorAll('#presets button,#colors button')){
    const chosen=b.parentNode.id==='colors'?draft.ink===b.title:designs[b.title].join('')===draft.pixels
    b.classList.toggle('chosen',chosen)
    b.setAttribute('aria-pressed',chosen)
  }
  $('undo').disabled=!undo.length
  const dirty=Object.keys(saved).some(key=>saved[key]!==draft[key])
  $('revert').disabled=!dirty
  $('apply').disabled=!dirty&&!onApply
  $('status').textContent=dirty?'Preview · Unsaved changes':'Mockup · This tab only'
}
function load(values){
  draft={...values}
  for(const key of fields)$(key).value=draft[key]
  undo=[]
  render()
}
for(const key of fields)$(key).oninput=()=>{draft[key]=$(key).value;render()}
$('example').onchange=render
function replaceSeal(bits){
  if(bits!==draft.pixels)undo.push(draft.pixels)
  draft.pixels=bits
  render()
}
for(const [group,choices] of [['presets',designs],['colors',inks]]){
  for(const [name,value] of Object.entries(choices)){
    const b=document.createElement('button')
    b.className='raised'
    b.title=name
    b.setAttribute('aria-label',name)
    if(group==='presets'){
      b.append(icon(value.join(''),27))
      b.onclick=()=>replaceSeal(value.join(''))
    }else{
      const swatch=document.createElement('i')
      swatch.style.background=value
      b.append(swatch)
      b.onclick=()=>{draft.ink=name;render()}
    }
    $(group).append(b)
  }
}
function paint(i,bit){
  draft.pixels=draft.pixels.slice(0,i)+bit+draft.pixels.slice(i+1)
  render()
}
for(let i=0;i<81;i++){
  const cell=document.createElement('button')
  cell.dataset.index=i
  cell.setAttribute('aria-label','Row '+(Math.floor(i/9)+1)+', column '+(i%9+1))
  cell.tabIndex=i===0?0:-1
  cell.onkeydown=e=>{
    const jump={ArrowLeft:-1,ArrowRight:1,ArrowUp:-9,ArrowDown:9}[e.key]
    if(!jump)return
    e.preventDefault()
    const next=$('pixels').children[i+jump]
    if(next){cell.tabIndex=-1;next.tabIndex=0;next.focus()}
  }
  cell.onclick=e=>{
    if(e.detail===0){undo.push(draft.pixels);paint(i,draft.pixels[i]==='1'?'0':'1')}
  }
  $('pixels').append(cell)
}
function draw(e){
  const cell=view.elementFromPoint(e.clientX,e.clientY)
  if(!cell||cell.parentNode!==$('pixels'))return
  const i=Number(cell.dataset.index)
  if(stroke===null){
    undo.push(draft.pixels)
    stroke=draft.pixels[i]==='1'?'0':'1'
  }
  if(draft.pixels[i]!==stroke)paint(i,stroke)
}
$('pixels').onpointerdown=e=>{
  if(e.button!==0||!e.isPrimary)return
  $('pixels').setPointerCapture(e.pointerId)
  draw(e)
}
$('pixels').onpointermove=e=>{if($('pixels').hasPointerCapture(e.pointerId))draw(e)}
$('pixels').onlostpointercapture=()=>stroke=null
$('clear').onclick=()=>replaceSeal('0'.repeat(81))
$('undo').onclick=()=>{draft.pixels=undo.pop();render()}
$('defaults').onclick=()=>load(defaults)
$('revert').onclick=()=>load(saved)
$('apply').onclick=()=>{
  saved={...draft,assistant:draft.assistant.trim()||'Kokoro',user:draft.user.trim()}
  load(saved)
  $('status').textContent='Applied for this session'
  if(onApply)onApply({...saved})
}
if(onApply){
  $('close').textContent='×'
  $('close').setAttribute('aria-label','Cancel')
}
function toggle(){
  if(onApply){load(saved);host.parentElement.close();return}
  $('settings').hidden=!$('settings').hidden
  $('open').classList.toggle('on',!$('settings').hidden)
}
$('close').onclick=$('open').onclick=toggle
load(saved)

  return function openSettings(profile){
    saved={...profile}
    load(saved)
    host.parentElement.showModal()
    $('assistant').focus()
    $('assistant').select()
  }
}
return {mount,defaults,icon,format,inks}
})()
