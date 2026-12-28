'use strict'
// Dew's coordinates are in body radii, with +Y up and the camera on +Z.
// Project one articulated mesh into a shared vertex buffer for both renderers.
const dew3D = (() => {
 const {sin,cos,exp,sqrt,min,max,abs,PI}=Math, tau=2*PI
 const sat=n=>max(0,min(1,n)), mix=(a,b,f)=>a+(b-a)*f
 function smooth(a,b,t){let f=sat((t-a)/(b-a));return f*f*(3-2*f)}
 const bell=x=>exp(-x*x),blend=(a,b,t)=>a.map((n,i)=>mix(n,b[i],t))
 const clamp=(v,a,b)=>max(a,min(b,v))
 const white=0xfbffff,ink=0x123e98,azure=0x168aff,violet=0x8054ff

 // Bake the reflection of two studio lights, the sky and a floor caustic
 // once. Equal-area normal mapping keeps the bright rim sharp at grazing angles.
 const N=512,sole=-1
 function water(pixels=new Uint8Array(N*N*8),start=0,end=N){
   for(let i=start,k=start*N*4;i<end;i++)for(let j=0;j<N;j++){
     const u=(j+.5)*2/N-1,v=(i+.5)*2/N-1,q=u*u+v*v
     const z=max(0,1-q),r=sqrt((1-z*z)/max(.00000001,q)),x=u*r,y=v*r
     const a=2*x*z,b=2*y*z,c=2*z*z-1
     const glint=(dx,dy,dz,p)=>sat((a*dx+b*dy+c*dz)/sqrt(dx*dx+dy*dy+dz*dz))**p
     const sun=.32*glint(-.68,.94,.73,42)+1.4*glint(-.68,.94,.73,390)+.23*glint(1.1,.33,-.67,90)
     const side=bell((a+.93)*15)*smooth(-.72,.2,b)
     const stripe=bell((b-.31-.11*a+.11*a*a)*15)*smooth(0,.56,abs(a))
     const caustic=bell((y+.69+.14*x-.56*x*x)*20)*smooth(.3,.8,z)
     const sky=smooth(.02,.74,b),bright=sat(b*.48+.53)**7
     const haze=sat(.325*y-.42*x+.34),core=smooth(.63,.99,z)*.51
     const f=(1-z)**3.3,reflection=.35*sat(1.02-z*.88)+.39*f,edge=(1-z)**1.6
     const bounce=bell((z-.535)*6)*sat(-y*1.6+.05),fog=smooth(.7,.2,z)
     const spot=glint(.89,.47,-.11,87)*.58,hot=glint(-.9,.24,-.45,285)
     const rim=bell((z-.328)*33)*(.56+.44*sat(-x-.15)),pin=glint(-.62,.76,-.76,91)
     const R=mix(mix(.017-.017*haze,.001,core),.004+.396*sky+.85*bright,reflection)
     const G=mix(mix(.13+.544*haze,.272,core),.133+.693*sky+.77*bright,reflection)
     const B=mix(mix(.61+.45*haze,.873,core),.66+.43*sky+.62*bright,reflection)
     pixels[k++]=255*sat(R+.47*f+.42*edge+.07*bounce+.244*caustic+.08*stripe+.34*side-.009*x+.07*fog+.69*sun+.82*spot+.88*hot+pin+.58*rim)
     pixels[k++]=255*sat(G+.50*f+.56*edge+.32*bounce+.533*caustic+.135*stripe+.27*side-.042*x+.215*fog+.62*sun+.99*spot+.94*hot+pin+.52*rim)
     pixels[k++]=255*sat(B+.60*f+.59*edge+.52*bounce+.496*caustic+.18*stripe+.23*side-.064*x+.25*fog+.53*sun+1.08*spot+hot+pin+.495*rim)
     pixels[k++]=255*sat(.54+.35*smooth(.54,.99,z)+.37*smooth(.55,.15,z)+.21*sat(sun*2+caustic+side))
     // A denser, darker layer of glass on the underside of the feet.
     const j2=k+N*N*4-4,light=smooth(-.88,.78,y),edgeLight=smooth(.6,.04,z)
     pixels[j2]=min(255,6+pixels[k-4]*(.13+.34*light+.18*edgeLight))
     pixels[j2+1]=min(255,24+pixels[k-3]*(.23+.45*light+.14*edgeLight))
     pixels[j2+2]=min(255,114+pixels[k-2]*(.29+.32*light)+20*edgeLight)
     pixels[j2+3]=235+19*edgeLight
   }
   return pixels
 }
 const vertices=new Float32Array(30000*6),indices=new Uint16Array(180000)
 let count=0,num=0
 function webgl(gl,texture){
   const program=gl.createProgram()
   const attach=(type,source)=>{
     const s=gl.createShader(type);gl.shaderSource(s,source);gl.compileShader(s)
     if(!gl.getShaderParameter(s,gl.COMPILE_STATUS))throw Error(gl.getShaderInfoLog(s))
     gl.attachShader(program,s);gl.deleteShader(s)
   }
   attach(gl.VERTEX_SHADER,`
    attribute vec3 p, material;
    varying mediump vec2 uv;
    varying mediump vec4 tint;
    void main(){
      gl_Position=vec4(p,1.);
      uv=material.xy;
      float color=material.z;
      tint=vec4(floor(color/65536.),mod(floor(color/256.),256.),mod(color,256.),255.)/255.;
    }`)
   attach(gl.FRAGMENT_SHADER,`
    precision mediump float;
    varying vec2 uv;
    varying vec4 tint;
    uniform sampler2D glass;
    void main(){gl_FragColor=uv.x<0.?tint:texture2D(glass,uv);}
   `)
   gl.linkProgram(program)
   if(!gl.getProgramParameter(program,gl.LINK_STATUS))throw Error(gl.getProgramInfoLog(program))
   gl.useProgram(program)
   gl.bindTexture(gl.TEXTURE_2D,gl.createTexture())
   gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,N,2*N,0,gl.RGBA,gl.UNSIGNED_BYTE,texture)
   gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,gl.LINEAR)
   gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_WRAP_S,gl.CLAMP_TO_EDGE)
   gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_WRAP_T,gl.CLAMP_TO_EDGE)
   gl.bindBuffer(gl.ARRAY_BUFFER,gl.createBuffer())
   gl.bufferData(gl.ARRAY_BUFFER,vertices.byteLength,gl.DYNAMIC_DRAW)
   gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER,gl.createBuffer())
   gl.bufferData(gl.ELEMENT_ARRAY_BUFFER,indices.byteLength,gl.DYNAMIC_DRAW)
   for(const [name,offset] of [['p',0],['material',12]]){
     const loc=gl.getAttribLocation(program,name)
     gl.enableVertexAttribArray(loc);gl.vertexAttribPointer(loc,3,gl.FLOAT,false,24,offset)
   }
   gl.enable(gl.DEPTH_TEST)
   return size=>{
     gl.viewport(0,0,size,size);gl.clear(gl.COLOR_BUFFER_BIT|gl.DEPTH_BUFFER_BIT)
     gl.bufferSubData(gl.ARRAY_BUFFER,0,vertices.subarray(0,count*6))
     gl.bufferSubData(gl.ELEMENT_ARRAY_BUFFER,0,indices.subarray(0,num))
     gl.drawElements(gl.TRIANGLES,num,gl.UNSIGNED_SHORT,0)
   }
 }

 // A small Z-buffer for browsers with hardware acceleration disabled.
 // It shares the exact same model, eye rig, projection and materials.
 function software(ctx,tex){
   const map=new Uint32Array(tex.buffer),v=vertices
   let pixels,rgba,depth
   return size=>{
     if(pixels?.width!==size){
       pixels=ctx.createImageData(size,size);rgba=new Uint32Array(pixels.data.buffer)
       depth=new Float32Array(size*size)
     }
     depth.fill(1);rgba.fill(0)
     for(let k=0;k<count*6;k+=6){
       v[k]=(v[k]+1)*size*.5-.5;v[k+1]=(1-v[k+1])*size*.5-.5
       v[k+3]*=N;v[k+4]*=2*N
     }
     for(let i=0;i<num;i+=3){
       const a=6*indices[i],b=6*indices[i+1],c=6*indices[i+2]
       const x=v[a],y=v[a+1],bx=v[b]-x,by=v[b+1]-y,cx=v[c]-x,cy=v[c+1]-y
       const det=bx*cy-by*cx
       if(abs(det)<.0001)continue
       const x0=max(0,Math.ceil(x+min(0,bx,cx))),x1=min(size-1,Math.floor(x+max(0,bx,cx)))
       const y0=max(0,Math.ceil(y+min(0,by,cy))),y1=min(size-1,Math.floor(y+max(0,by,cy)))
       const z=v[a+2],dz=v[b+2]-z,ez=v[c+2]-z
       const u=v[a+3],du=v[b+3]-u,eu=v[c+3]-u,t=v[a+4],dt=v[b+4]-t,et=v[c+4]-t
       const rgb=v[a+5]|0,solid=0xff000000|((rgb&255)<<16)|(rgb&65280)|(rgb>>16)
       const db=cy/det,dc=-by/det
       for(let iy=y0;iy<=y1;iy++){
         let l=((x0-x)*cy-(iy-y)*cx)/det,m=((iy-y)*bx-(x0-x)*by)/det
         for(let ix=x0,j=iy*size+x0;ix<=x1;ix++,j++,l+=db,m+=dc){
           if(l<-.00001||m<-.00001||l+m>1.00001)continue
           let d=z+l*dz+m*ez
           if(d>=depth[j])continue
           depth[j]=d
           rgba[j]=u<0?solid:map[((t+l*dt+m*et)|0)*N+((u+l*du+m*eu)|0)]
         }
       }
     }
     ctx.putImageData(pixels,0,0)
   }
 }

 // Column-major rigid transforms, followed by the camera projection.
 function frame(m,x=0,y=0,z=0,pitch=0,yaw=0,roll=0){
   const a=cos(pitch),b=sin(pitch),c=cos(yaw),d=sin(yaw),e=cos(roll),f=sin(roll)
   let t=[c*e+d*b*f,a*f,c*b*f-d*e, d*b*e-c*f,a*e,d*f+c*b*e, d*a,-b,c*a,x,y,z]
   if(!m)return t
   for(let k=0;k<12;k+=3){
     const u=t[k],v=t[k+1],w=t[k+2]
     for(let j=0;j<3;j++)t[k+j]=u*m[j]+v*m[3+j]+w*m[6+j]+(k===9?m[9+j]:0)
   }
   return t
 }
 const camera=frame(null,0,-.353*cos(.047),-.353*sin(.047),.047)
 function point(m,x,y,z,nx,ny,nz,paint){
   const X=m[0]*x+m[3]*y+m[6]*z+m[9],Y=m[1]*x+m[4]*y+m[7]*z+m[10],Z=m[2]*x+m[5]*y+m[8]*z+m[11]
   const k=12/(12-Z)/1.785
   let u=-1,v=-1
   if(paint<=0){
     const ax=m[0]*nx+m[3]*ny+m[6]*nz,ay=m[1]*nx+m[4]*ny+m[7]*nz,az=m[2]*nx+m[5]*ny+m[8]*nz
     const len=1/sqrt(ax*ax+ay*ay+az*az),vx=X/(12-Z),vy=Y/(12-Z)
     const facing=max(0,(az-ax*vx-ay*vy)*len)
     const w=.498*len/sqrt(1+facing)
     u=clamp(.5+(ax+az*vx*.65)*w,.001,.999)
     v=(clamp(.5+(ay+az*vy*.65)*w,.001,.999)+(paint===sole?1:0))*.5
   }
   const i=count++*6
   vertices[i]=X*k;vertices[i+1]=Y*k;vertices[i+2]=-Z*.38
   vertices[i+3]=u;vertices[i+4]=v;vertices[i+5]=paint
 }
 function tri(a,b,c){indices[num++]=a;indices[num++]=b;indices[num++]=c}
 function grid(start,w,h){
   for(let y=0;y<h;y++)for(let x=0;x<w;x++){
     let a=start+y*(w+1)+x,b=a+w+1
     tri(a,a+1,b);tri(a+1,b+1,b)
   }
 }
 function lathe(w,h,profile){
   let mesh=[]
   for(let j=0;j<=h;j++){
     const [r,y,rn,yn]=profile(j/h)
     for(let i=0;i<=w;i++){
       const a=tau*i/w
       mesh.push(r*cos(a),y,r*sin(a),rn*cos(a),yn,rn*sin(a))
     }
   }
   return {w,h,data:new Float32Array(mesh)}
 }
 const body=lathe(88,60,v=>{
   if(v<.625){const t=-PI*.5+v*(PI*.5+.59)*1.6;return [cos(t),sin(t),cos(t),sin(t)]}
   const z=(v-.625)/.375,g=.59+.62*z**25
   return [cos(.59)*(1-z),.55636+1.335*z-.057*z**16,cos(g),sin(g)]
 })
 const globe=(w,h)=>lathe(w,h,v=>{let a=PI*(v-.5);return [cos(a),sin(a),cos(a),sin(a)]})
 const round=globe(28,16),small=globe(12,8)
 function shape(m,mesh,x,y,z,color=0){
   const begin=count,p=mesh.data
   for(let i=0;i<p.length;i+=6)point(m,p[i]*x,p[i+1]*y,p[i+2]*z,p[i+3]/x,p[i+4]/y,p[i+5]/z,color)
   grid(begin,mesh.w,mesh.h)
 }
 function ball(m,x,y,z,rx,ry,rz,color=0,angle=0){
   shape(frame(m,x,y,z,0,0,angle),rx<.1?small:round,rx,ry,rz,color)
 }
 function patch(m,x,y,z,w,h,color,angle=0,steps=32){
   const f=frame(m,x,y,z,0,0,angle),base=count
   point(f,0,0,0,0,0,1,color)
   for(let j=0;j<=steps;j++){
     point(f,w*cos(tau*j/steps),h*sin(tau*j/steps),0,0,0,1,color)
     if(j)tri(base,base+j,base+j+1)
   }
 }
 function stroke(m,pts,width,color){
   const base=count
   for(let j=0;j<pts.length;j++){
     const a=pts[max(0,j-1)],b=pts[min(pts.length-1,j+1)],p=pts[j]
     const t=Math.atan2(b[1]-a[1],b[0]-a[0])
     for(const s of [-width,width])point(m,p[0]-s*sin(t),p[1]+s*cos(t),p[2],0,0,1,color)
   }
   grid(base,1,pts.length-1)
   for(const e of [pts[0],pts.at(-1)])patch(m,...e,width,width,color,0,12)
 }
 function sparkle(m,x,y,z,r,angle,color){
   if(r<.003)return
   let f=frame(m,x,y,z,0,0,angle),base=count
   point(f,0,0,0,0,0,1,color)
   for(let i=0;i<=32;i++){
     const a=tau*i/32
     point(f,r*cos(a)**3,r*sin(a)**3,0,0,0,1,color)
     if(i)tri(base,base+i,base+i+1)
   }
 }

 // The markings sit on the curved droplet, so their width and visibility
 // change naturally as Dew turns away and comes back into view.
 function face(head,ear,s){
   const a=sin(ear),b=cos(ear)
   function skin(x,y){
     const u=b*x+a*y,v=(b*y-a*x)/.965
     const r2=v>.55636?(.831*(1.89136-v)/1.335)**2:1-v*v
     return sqrt(max(.005,r2-u*u))+.009
   }
   function oval(x,y,w,h,color,bend=0,roll=0){
     const base=count
     for(let i=0;i<=28;i++){
       let q=sin((i/28-.5)*PI),xx=x+w*q,yy=y+bend*(.45-q*q)+q*roll
       const tall=h*sqrt(max(0,1-q*q))
       for(let j=0;j<=4;j++){
         const yj=yy+tall*(j*.5-1)
         point(head,xx,yj,skin(xx,yj)+.01*(1-q*q)*(1-((j-2)/2)**2),0,0,1,color)
       }
     }
     grid(base,4,28)
   }
   for(const sign of [-1,1]){
     const blink=max(s.blink,sign>0?s.wink:0),sweet=s.sweet
     const shut=max(blink,sweet),squint=shut*shut
     const x=sign*(.284-s.near*.016)+s.lookX
     const y=.047+s.lookY+sign*.014*s.near
     const w=mix(.069+.01*s.wow,.115,shut)
     const h=mix(.164+.035*s.wow+.012*sign*s.near,.023,shut)
     const bend=(sweet>.22||s.wink>.4?.064:-.042)*squint
     oval(x,y,w,h,white,bend,sign*.009*s.near)
     if(s.blush>.03)oval(sign*.454+s.lookX*.65,-.151+s.lookY*.47,.126*s.blush,.046*s.blush,0xffabbc)
   }
   const mouth=[]
   const open=max(s.wow,s.laugh,s.talk||0),mw=(.149+.044*s.joy-.048*(s.sleep||0))*(1-open)+.008*open,mx=s.lookX*.42,my=-.256+s.lookY*.4
   for(let j=-12;j<=12;j++){
     const f=j/12,x=mx+mw*f,y=my+(.081+.034*s.joy-.021*s.listen-.043*(s.sleep||0))*(1-open)*f*f
     mouth.push([x,y,skin(x,y)+.005])
   }
   if(open<.89)stroke(head,mouth,.024,white)
   if(s.talk>.08&&s.wow<.2)oval(mx,my+.019,.13-.049*s.talk,.022+.094*s.talk,white,-.05*(1-s.talk))
   if(s.wow>.08)oval(mx,my+.009,.061*s.wow,.083*s.wow,white)
   if(s.laugh>.12)oval(mx,my+.056,.165*s.laugh,.088*s.laugh,white,-.056*s.laugh)
   // Catchlight on the pointed end
   let base=count
   const tip=frame(head,0,0,0,0,0,ear)
   for(let i=0;i<=32;i++){
     let t=PI*(i/32-.5),y=1.113+.204*sin(t)
     for(let j=0;j<=6;j++){
       let x=.113*cos(t)*(j/3-1)
       point(tip,x,y*.965,sqrt((.831*(1.891-y)/1.335)**2-x*x)+.012,0,0,1,0xdcfaff)
     }
   }
   grid(base,6,32)
 }

 // Props from the voice, action, memory and task chapters.
 function props(m,t,w){
   if(w.listening>.01){
     for(let j=0;j<2;j++){
       const q=(t*.96+.5*j)%1,arc=[]
       for(let i=0;i<=16;i++){
         let a=(i/16-.5)*1.29
         arc.push([.94+(.32+q*.32)*cos(a),.38+(.44+q*.27)*sin(a),.48])
       }
       stroke(m,arc,.038*w.listening*sin(q*PI),j?azure:0x30caff)
     }
   }
   if(w.hearing>.01){
     for(let j=-2;j<=2;j++){
       const h=(.064+(.095+.21*(1-abs(j)/2))*(.51+.49*sin(15*t+j)))*w.hearing
       const x=1.14+.158*j
       stroke(m,[[x,.958-h,.6],[x,.958+h,.6]],.051*w.hearing,j%2?azure:0x244ee5)
     }
   }
   if(w.memory>.01){
     const r=w.memory,f=frame(m,1.065,.66+.073*sin(2.5*t),.6,-.095,.22*cos(2*t),-.115)
     const rect=(x,y,z,width,height,color)=>{
       const b=count
       for(const i of [-1,1])for(const j of [-1,1])point(f,(x+i*width)*r,(y+j*height)*r,z,0,0,1,color)
       grid(b,1,1)
     }
     rect(0,0,.01,.303,.39,0x5c36ca);rect(.032,.03,.02,.272,.351,white)
     rect(.035,.046,.03,.273,.337,violet)
     stroke(f,[[-.08,-.054],[.042,.048],[.154,-.054],[.154,.247],[-.08,.247],[-.08,-.054]].map(([x,y])=>[x*r,y*r,.045]),r*.026,white)
     sparkle(f,.32*r,.462*r,.04,(.131+.026*sin(t*5))*r,.23,white)
   }
   if(w.working>.01){
     const r=w.working,f=frame(m,0,-.675+.032*cos(6*t),1.116,.02,0,-t*2.75)
     for(let i=0;i<8;i++){
       const a=tau*i/8
       ball(f,.298*r*cos(a),.298*r*sin(a),0,.126*r,.085*r,.095*r,0x27beff,a)
     }
     patch(f,0,0,.025,.31*r,.31*r,0x27beff)
     patch(f,0,0,.104,.174*r,.174*r,white)
     patch(f,0,0,.107,.107*r,.107*r,0x1264de)
   }
   if(w.guide>.01){
     const r=w.guide*.82,f=frame(m,1.105,.75+.114*sin(t*3),.76,0,0,.12*sin(t*3))
     const outline=[[-.31,.51],[-.249,-.387],[-.044,-.214],[.126,-.526],[.319,-.414],[.145,-.105],[.43,-.068]]
     for(let layer=0;layer<2;layer++){
       const p=outline.map(([x,y])=>[x*r,y*r,layer*.04]),color=layer?white:ink,k=count
       for(let v of p)point(f,...v,0,0,1,color)
       for(let [a,b,c] of [[0,1,2],[0,2,5],[0,5,6],[2,3,4],[2,4,5]])tri(k+a,k+b,k+c)
       for(let j=0;j<7;j++)stroke(f,[p[j],p[(j+1)%7]],r*(layer?.021:.069),color)
     }
   }
   if(w.done>.01){
     const r=w.done,f=frame(m,1.075,.947+.084*cos(3*t),.59,0,.2*sin(t*3),.06)
     patch(f,0,0,0,.344*r,.344*r,white)
     patch(f,0,0,.004,.286*r,.286*r,0x08bf8c)
     stroke(f,[[-.141*r,.003,.02],[-.038*r,-.105*r,.02],[.151*r,.104*r,.02]],r*.048,white)
   }
 }

 // Story props share the mascot's camera, lighting and turn.
 function storyProps(m,t,alternate){
   const step=(a,b)=>smooth(a,b,t)
   const card=(f,x,y,z,w,h,color)=>{
     const base=count
     for(const i of [-1,1])for(const j of [-1,1])point(f,x+i*w,y+j*h,z,0,0,1,color)
     grid(base,1,1)
   }
   const paper=(x,y,roll)=>frame(m,x,y,1.24,0,0,roll)
   const gold=0xffb62f,coral=0xff6273
   if(t>3.4&&t<12){
     const y=-1.88+1.11*(step(3.4,4.3)-step(11,12))
     const folder=frame(m,0,y,1.13)
     card(folder,-.24,.18,0,.18,.11,gold)
     card(folder,0,0,.01,.44,.2,gold)
     for(let i=0;i<3;i++){
       const u=step(4+i*.49,5.3+i*.49)
       if(u<=0||u>=1)continue
       const f=paper((i%2?1:-1)*1.32*(1-u),.59-1.37*u+.22*sin(PI*u),.4*sin(t*5))
       card(f,0,0,0,.14,.15,[violet,coral,azure][i])
       card(f,0,.035,.01,.09,.017,white)
     }
     if(t>6&&t<10.7){
       const land=step(6,7.4),catchIt=step(8.2,9.3),file=step(9.45,10.65)
       const dodge=alternate?sin(PI*catchIt):0
       const x=1.98-2.18*land+1.24*catchIt-1.04*file+.37*dodge
       const h=.44+.69*land+.33*sin(PI*land)-.58*catchIt+.32*sin(PI*catchIt)-1.32*file+.36*dodge
       const photo=paper(x,h,-.4+.47*land+.19*sin(5*t)*(1-file))
       card(photo,0,0,0,.23,.19,white)
       card(photo,0,.025,.01,.205,.132,0x80dfff)
       patch(photo,.102,.074,.025,.044,.044,gold)
       stroke(photo,[[-.17,-.068,.03],[-.063,.038,.03],[.08,-.068,.03]],.038,0x16ac95)
     }
     card(folder,0,-.06,.29,.45,.18,0xffcf52)
     card(folder,0,-.04,.30,.125,.035,white)
   }
   if(t>11&&t<20){
     const reveal=step(11,12.3),slide=step(14,16),back=step(16.45,17.7),exit=step(19,20)
     const x=-.89-.36*slide+.22*back
     const f=paper(x,-1.77+2.46*reveal-2.3*exit,.15*sin(PI*slide)-.13*sin(PI*back))
     card(f,0,0,0,.30,.28,white)
     card(f,0,.20,.02,.30,.081,coral)
     for(let i=-1;i<=1;i++)for(let j=0;j<2;j++)patch(f,i*.16,.028-j*.155,.04,.045,.045,i===1&&j?coral:ink)
   }
   if(t>14&&t<28){
     const lift=step(14,15.35),fold=step(20.6,22.1)-step(22.7,23.15)+step(24,25.1)
     const away=step(25.2,26.05),out=step(26.6,28)
     const y=.76*lift-.05-1.8*(1-lift)-1.39*step(18.5,20.4)-1.15*out
     const f=paper(1.09*lift-1.09*step(18.5,20.4)**2,y-.11*away,.08*sin(t*3)+.28*sin(PI*step(18.5,20.4)))
     const h=.36-.135*fold,w=.27+.12*fold
     card(f,0,0,0,w,h,white)
     if(fold<.93)for(let i=-1;i<=1;i++)card(f,0,i*.135,.018,.172,.023*(1-fold),violet)
     if(fold>.02)stroke(f,[[-w,.18,.03],[0,.18-.26*fold,.03],[w,.18,.03]],.027*fold,ink)
     if(away)card(f,0,-1.05+.88*away,.07,.48,.14,azure)
   }
 }
 function model(s){
   count=num=0
   const {time:t,weights:w,jump,joy,wave,stretch,tilt,yaw,pitch,turn,spinPitch,ear}=s
   const bob=jump+stretch*.78-.025*s.listen
   const rig=frame(camera,0,bob,0,spinPitch,turn+yaw*.39)
   const head=frame(rig,0,0,0,pitch,yaw*.61,tilt)
   for(let i=0;i<9;i++)head[i]*=1+stretch*(i>=3&&i<6?1:-.46)
   shape(frame(head,0,0,0,0,0,ear),body,1,.965,1)
   face(head,ear,s)
   for(const k of [-1,1]){
     const foot=frame(rig,k*.386,-1.033-bob+jump*1.19,.22,.119+jump*.31,k*.207,k*jump*.82)
     ball(foot,0,0,.039,.272,.219,.354,sole)
     ball(foot,0,.055,.087,.246,.181,.322)
     const right=k>0
     let hand=[k*1.077,-.16+k*.046*sin(t*2.16),.27,k*.34]
     if(right){
       hand=blend(hand,[1.027+.091*sin(13*t),.41+.061*cos(13*t),.42,-.47+.57*sin(13*t)],wave)
       hand=blend(hand,[.966,.34+.036*cos(2.8*t),.55,.28],w.listening)
       hand=blend(hand,[1.034,.12+.075*sin(7*t),.33,-.09],w.hearing)
       hand=blend(hand,[1.028,-.088+.09*sin(t*2.5),.482,-1.19],w.memory)
       hand=blend(hand,[1.11,.098+.11*sin(3*t),.47,-1.14],w.guide)
     }else hand[1]-=.192*(w.listening+w.memory)
     hand=blend(hand,[k*.65,-.59-.074*k*sin(6*t),.787,k*.48],w.working)
     hand=blend(hand,[k*1.067,.12+jump*.88+.076*k,.32,-k*(.44+jump)],joy)
     hand[1]+=k*tilt*.32-pitch*.16
     if(s.rightReach!=null&&!s.joy){
       if(right)hand=blend(hand,[.98,.38,1.09,-.52],s.rightReach)
       else hand=blend(hand,[-1.16,.52,.96,.45],s.leftReach)
       hand=blend(hand,[k*.44,-.66,1.09,k*.7],s.fold)
       hand=blend(hand,[k*.87,.85,.55,-k*.55],s.yawn)
     }
     if(s.sleep)hand=blend(hand,[k*.224,-.565,.932,k*1.237],s.sleep)
     const palm=frame(rig,hand[0],hand[1],hand[2],-.088,.07,hand[3])
     shape(palm,round,.152,.239,.161)
   }
   if(s.story!=null){
     storyProps(rig,s.story,s.alternate)
     props(rig,t,{...w,working:0,guide:0,memory:0,listening:max(w.listening,smooth(29,30,s.story))})
   }else props(rig,t,w)
   for(let j=0;j<3;j++){
     const side=j===1?1:-1,l=s.spark[j]
     sparkle(rig,side*(j===2?1.42:1.19),[.74,1.055,.18][j]+l*.18,.62,l*.181,t*2.32,0xffc535)
   }
 }

 const stage=document.querySelector('#waterDew'),front=document.querySelector('.mascot')
 const motion=matchMedia('(prefers-reduced-motion: reduce)')
 const weights={listening:0,memory:0,working:0,guide:0,hearing:0,done:0}
 let view,draw,texture,softwareMode=false,button=null
 let time=0,prior=0,lastPaint=-1,nextBlink=2.5,blinkAt=-10,clicked=-10,reaction=-1
 let dx=0,dy=0,eyeX=0,eyeY=0,headX=0,headY=0,neck=0,near=0,closeAt=-10,inside=false
 let press=null,preventClick=false,turn=0,targetTurn=0,spinPitch=0,spinSpeed=0
 let pointer=null,activated=0,previousPose='',succeeded=-10
 const now=()=>performance.now()*.001
 function init(useCPU=false){
   const el=document.createElement('canvas')
   el.className='dew-model';el.setAttribute('aria-hidden','true')
   if(!texture)texture=water()
   try{
     const gl=!useCPU&&el.getContext('webgl',{alpha:true,premultipliedAlpha:false,antialias:true,depth:true,powerPreference:'low-power'})
     if(gl){
       draw=webgl(gl,texture)
       el.addEventListener('webglcontextlost',event=>{
         event.preventDefault()
         if(view===el){init(true);lastPaint=-1}
       })
     }else{
       softwareMode=true
       draw=software(el.getContext('2d'),texture)
     }
     if(view?.isConnected)view.replaceWith(el)
     view=el
   }catch(e){
     if(!useCPU)init(true)
     else draw=null
   }
 }
 // Split the material bake over the first beats of the rain intro.
 function prepare(){
   if(view||motion.matches)return
   let row=0,pixels=new Uint8Array(N*N*8)
   function batch(){
     if(view||motion.matches)return
     water(pixels,row,min(row+12,N));row+=12
     if(row<N){requestAnimationFrame(batch);return}
     texture=pixels
     init()
   }
   requestAnimationFrame(batch)
 }
 function hide(){
   if(!button)return
   button.removeAttribute('aria-description')
   button.classList.remove('live-dew','turning')
   view.remove()
   prior=0;button=null;press=null
   clicked=closeAt=succeeded=-10;inside=false;near=eyeX=eyeY=headX=headY=neck=0
   for(const key in weights)weights[key]=0
   turn=targetTurn=spinPitch=spinSpeed=0
 }
 function greet(){
   clicked=time;reaction=(reaction+1)%3;nextBlink=time+2.7
 }
 function track(e){
   if(!e.isPrimary||motion.matches)return
   pointer={x:e.clientX,y:e.clientY,last:now(),touch:e.pointerType==='touch'}
   if(!press||press.id!==e.pointerId)return
   if(!press.moved&&Math.hypot(e.clientX-press.x,e.clientY-press.y)<6)return
   press.moved=preventClick=true
   const delta=(e.clientX-press.x)/press.width*tau*1.1
   const speed=(press.start+delta-targetTurn)/max(.009,now()-press.last)
   press.velocity=mix(press.velocity,clamp(speed,-14,14),.53)
   targetTurn=press.start+delta
   press.pitch=clamp((e.clientY-press.y)/press.width*2.8,-.68,.68)
   press.last=now()
 }
 function release(e){
   if(!press||e?.pointerId!=null&&e.pointerId!==press.id)return
   if(!press.moved)targetTurn=tau*Math.round(turn/tau)
   else{
     let fling=now()-press.last<.12?press.velocity*.18:0
     targetTurn=tau*Math.round((targetTurn+fling)/tau)
   }
   button?.classList.remove('turning')
   press=null
 }
 function leave(){pointer=null;release()}
 window.addEventListener('pointermove',track,{passive:true})
 window.addEventListener('pointerdown',track,{passive:true})
 window.addEventListener('pointerup',release,{passive:true})
 window.addEventListener('pointercancel',e=>{pointer=null;release(e)})
 document.documentElement.addEventListener('pointerleave',()=>{if(!press)pointer=null})
 window.addEventListener('blur',leave)
 document.addEventListener('visibilitychange',()=>{if(document.hidden)leave();prior=0})
 motion.addEventListener('change',()=>{leave();if(motion.matches)hide()})
 for(const host of [front,stage].filter(Boolean)){
   host.addEventListener('pointerdown',e=>{
     preventClick=false
     if(button!==host||motion.matches||host.dataset.docked||!e.isPrimary||e.button!==0)return
     const width=host.getBoundingClientRect().width
     press={id:e.pointerId,x:e.clientX,y:e.clientY,width,start:turn,last:now(),pitch:spinPitch,velocity:0,moved:false}
     targetTurn=turn;spinSpeed=0
     host.setPointerCapture(e.pointerId)
     host.classList.add('turning')
   })
   host.addEventListener('lostpointercapture',release)
   host.addEventListener('click',e=>{
     if(preventClick&&e.detail){e.stopImmediatePropagation();e.preventDefault();preventClick=false;return}
     if(!motion.matches&&!host.dataset.docked)greet()
   },true)
   host.addEventListener('keydown',e=>{
     if(host!==button||motion.matches||host.dataset.docked||e.repeat)return
     if(e.key==='ArrowLeft'||e.key==='ArrowRight'){
       e.preventDefault()
       targetTurn=tau*(Math.round(turn/tau)+(e.key==='ArrowRight'?1:-1))
     }
   })
 }

 // Direction is measured relative to Dew's face, including during scroll.
 // Eye pursuit, head rotation and the spring at the tip have different lags.
 function animate(dt,x,y,size,angle,pose){
   const ease=rate=>1-exp(-dt*rate)
   time+=dt
   if(previousPose!==pose){
     if(pose==='done')succeeded=time
     previousPose=pose
   }
   for(const key in weights)weights[key]=mix(weights[key],Number(pose===key),ease(16))
   const w=weights,t=time,age=t-activated,reply=t-clicked
   const waking=smooth(.0,.32,age)
   const wavelet=(t,a,b,e)=>smooth(a-e,a,t)*smooth(b+e,b,t)
   const looking=pointer&&(!pointer.touch||now()-pointer.last<1.18)
   const dX=looking?(pointer.x-x)/size:0,dY=looking?(pointer.y-y)/size:0
   const radius=Math.hypot(dX,dY)
   const active=!!looking&&!press?.moved
   const localX=dX*cos(angle)+dY*sin(angle),localY=dY*cos(angle)-dX*sin(angle)
   const response=1/sqrt(.31**2+radius**2)
   const close=active&&radius<.29
   if(close&&!inside)closeAt=t
   inside=close
   near=mix(near,close?1:0,ease(9))
   const glance=w.memory+w.guide,attention=1-.39*(w.working+w.listening+glance)
   const wander=.09*sin(t*1.84)+.22*wavelet(t%8.4,4.42,5.18,.34)
   const listen=w.listening
   const lookAway=active?smooth(6,9,now()-pointer.last):1
   const interest=1-lookAway
   const hintX=-.235+wander+.88*glance+.16*w.hearing
   const hintY=-.085+.074*sin(t*1.42)+.79*w.working-.58*glance
   dx=active?mix(hintX,localX*response,interest*attention):hintX
   dy=active?mix(hintY,localY*response,interest*attention):hintY
   const blinkTime=t-blinkAt
   if(t>=nextBlink){blinkAt=t;nextBlink=t+2.48+Math.random()*2.55}
   const blink=wavelet(blinkTime,.071,.086,.074)
   const joy=wavelet(reply,.24,1.07,.23)
   const event=t-succeeded
   const hop=at=>{const a=sat((at-.141)/.593);return 4*a*(1-a)}
   const jump=(reaction===1?.22:.393)*hop(reply)+.19*hop(event)*(1-joy)
   const blinkHi=wavelet(reply,.76,1.01,.09)
   const wink=max(reaction===0?blinkHi:0,w.done*wavelet(event,.64,.85,.084))
   const sweet=max(reaction===1?wavelet(reply,.31,1.013,.131):0,near*wavelet(t-closeAt,1.05,1.34,.122)*(1-joy))
   const laugh=reaction===1?joy:0
   const wow=max(near*wavelet(t-closeAt,.13,.46,.114)*(1-joy),reaction===2?wavelet(reply,.25,.64,.141):0)
   const nod=w.hearing*(.5-.5*cos(8*t)),aim=(1-joy*.54)*(1-sweet*.51)
   eyeX=mix(eyeX,dx*aim,ease(24))
   eyeY=mix(eyeY,dy*aim,ease(24))
   headX=mix(headX,dx*aim,ease(8.6))
   headY=mix(headY,dy*aim,ease(8.6))
   neck=mix(neck,headX,ease(5.7))
   if(press)turn=mix(turn,targetTurn,ease(29))
   else{
     // Critically damped return to the closest complete revolution.
     const speed=6.7,v=turn-targetTurn,b=spinSpeed+v*speed,decay=exp(-speed*dt)
     spinSpeed=(spinSpeed-b*dt*speed)*decay
     turn=targetTurn+(v+b*dt)*decay
     if(abs(turn-targetTurn)<.0005&&abs(spinSpeed)<.005)targetTurn=turn=spinSpeed=0
   }
   spinPitch=mix(spinPitch,press?.pitch||0,ease(press?20:8))
   const squash=at=>-.087*bell((at-.121)/.061)+.067*bell((at-.238)/.092)-.07*bell((at-.754)/.054)
   const stretch=.014*sin(2.56*t)+squash(reply)+.59*squash(event)*(1-joy)
   const tilt=.035+.028*sin(1.89*t)-.103*neck+.11*near-.19*listen+.087*joy
   const wave=wavelet(age,.391,1.34,.317)+wavelet((age+1.31)%8.6,.42,1.32,.31)*(1-interest)
   return {time:t,weights:w,jump,joy:max(joy,w.done*.61),near,wave:min(1,wave+.58*near),stretch,tilt,turn,spinPitch,
     yaw:mix(-.148,(headX<0?.319:.411)*headX,waking),pitch:(headY>0?.266:.347)*headY*waking-.023+.093*nod+.065*jump,
     ear:.752+.024*sin(2.28*t)+.15*(neck-headX)+.041*near,
     lookX:(.107*eyeX+.068*(eyeX-headX))*waking,lookY:(-.101*eyeY-.047*(eyeY-headY))*waking,
     blink,wink,sweet,laugh,wow,blush:max(near*.8,joy,w.done*.5),listen,
     spark:[.338,.55,.754].map(k=>max(bell((reply-k)/.168),.8*bell((event-k)/.15)))}
 }
 // Window reactions blend into the current expression. While the blind is
 // down neither pointer tracking nor the click gesture affects the pose.
 function receive(p,m){
   const {light,sleep,impact,side,look,still}=m
   if(light){
     const burst=bell((impact-.24)/.26)*light
     const smile=light*smooth(0,.14,impact)*smooth(.75,.51,impact)
     const joyful=light*(still?.85:.52+.46*sin(p.time*2.24)**2)
     p.joy=max(p.joy,joyful);p.laugh=max(p.laugh,smile)
     p.blush=max(p.blush,.86*light);p.sweet=max(p.sweet,smile)
     p.pitch=mix(p.pitch,-.144-.085*look,light*.73)
     p.yaw=mix(p.yaw,.214*look*side,light*.78)
     p.lookY=mix(p.lookY,.05+.045*look,light*.72)
     p.lookX=mix(p.lookX,side*.11*look,light*.75)
     p.jump=max(p.jump,.224*burst)
     p.stretch+=burst*.057
     p.spark=p.spark.map((q,i)=>max(q,light*bell((impact-.11-i*.119)/.185)))
   }
   if(sleep){
     const breath=still?0:sin(p.time*1.77)
     const resting={yaw:-.062,pitch:.103,tilt:-.235+.015*breath,
       stretch:-.139+.026*breath,ear:.698,turn:0,spinPitch:0,
       lookX:0,lookY:-.013,blink:1,wink:0,sweet:0,joy:0,near:0,listen:0,
       wave:0,wow:0,laugh:0,blush:.55,jump:0}
     for(const key in resting)p[key]=mix(p[key],resting[key],sleep)
     p.spark=p.spark.map(q=>q*(1-sleep));p.sleep=sleep
   }
 }
 const scenes=[[2,'listening'],[4,'hearing'],[11,'working'],[14,'memory'],[20,'guide'],[26,'speaking'],[30,'done']]
 let elapsed=0,idle=0,yawn=-10,typed=-10,nodAt=-10
 function activity(kind){
   idle=0
   if(kind==='typing')typed=now()
   if(kind==='button')nodAt=now()
 }
 function story(dt,x,y,size,angle,elapsedFrame=dt){
   const paused=press||abs(turn-targetTurn)>.001||time-clicked<1.5
   if(!paused)elapsed=(elapsed+elapsedFrame)%60
   const t=elapsed%30
   const pose=scenes.find(([end])=>t<end)[1]
   idle+=elapsedFrame
   if(idle>=45&&pose!==previousPose&&pose!=='done'){
     yawn=time
     idle=-Infinity
   }
   const s=animate(dt,x,y,size,angle,pose)
   s.story=t
   s.alternate=elapsed>=30
   if(paused)return s
   const pulse=(at,width)=>bell((t-at)/width)
   const reach=pulse(9.22,.65),catchUp=pulse(16.65,.75),fold=pulse(21.5,.65)+pulse(24.7,.65)
   const stretch=bell((time-yawn-.8)/.48)
   const surprise=pulse(7.57,.35)+pulse(16.25,.35)+pulse(23.2,.28)
   const curious=1-smooth(.25,.85,now()-typed),nod=bell((now()-nodAt-.18)/.12)
   s.wave=0
   s.wow=max(s.wow,surprise,stretch)
   s.blink=max(s.blink,stretch)
   s.wink=max(s.wink,nod)
   s.pitch+=.18*nod-.15*stretch
   s.tilt+=.14*curious-.12*surprise
   s.lookY+=.063*pulse(7.7,1)-.04*fold+.045*curious
   s.lookX-=.073*catchUp+.033*pulse(7.7,1)
   s.rightReach=reach
   s.leftReach=catchUp
   s.fold=fold
   s.yawn=stretch
   if(t>20&&t<25.6){
     const envelope=smooth(20,20.4,t)*(1-smooth(25,25.6,t))
     s.talk=envelope*(.5+.5*sin(t*17+sin(8*t)))*(.68+.32*sin(5*t))
   }
   return s
 }
 function render(host,x,y,size,angle,pose,mood){
   const still=motion.matches&&mood?.still
   if((motion.matches&&!still)||size<1){hide();return false}
   if(!view)init()
   if(!draw)return false
   if(button!==host){
     hide();button=host;activated=time;lastPaint=-1;nextBlink=time+2.56;blinkAt=-10;previousPose=''
     host.querySelector('.figure,.character').append(view);host.classList.add('live-dew')
   }
   if(host.hasAttribute('data-sleep')||still)host.removeAttribute('aria-description')
   else if(!host.dataset.docked&&!host.hasAttribute('aria-description'))host.setAttribute('aria-description','Activate for a greeting. Drag to turn Dew or use the left and right arrow keys to spin.')
   const stamp=now()
   const busy=press||abs(turn-targetTurn)>.001||time-clicked<1.5||time-activated<1.9||pointer&&stamp-pointer.last<1.9
   const rate=busy?(softwareMode?68:110):15
   if(!still&&stamp-lastPaint<1/rate)return true
   const delta=prior?stamp-prior:.016
   const dt=min(.075,delta)
   prior=lastPaint=stamp
   const poseState=pose==='story'?story(dt,x,y,size,angle*PI/180,delta>.25?dt:delta):animate(still?0:dt,x,y,size,angle*PI/180,pose)
   if(mood)receive(poseState,mood)
   const limit=softwareMode?672:1024
   const desired=clamp(Math.ceil(size*max(softwareMode?1.5:1.36,devicePixelRatio)/64)*64,192,limit)
   if(view.width<desired||view.width>desired*1.5||view.height!==view.width)view.width=view.height=desired
   model(poseState)
   draw(view.width)
   return true
 }
 return {render,hide,prepare,activity}
})()
