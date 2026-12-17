// Acrobat host implementation. Original document scripts are loaded unmodified.
// The closure owns all live field state. PDF objects and UI use read-only snapshots.
// Acrobat's legacy replace callbacks receive empty strings for unmatched groups.
// The Windows probe in the development evidence verifies this observable behavior.
const __nativeReplace=String.prototype.replace;
String.prototype.replace=function(pattern,replacement){
  if(typeof replacement!=='function')return __nativeReplace.call(this,pattern,replacement);
  return __nativeReplace.call(this,pattern,function(...args){
    const end=args.length-(typeof args[args.length-1]==='object'?3:2);
    for(let i=1;i<end;i++)if(args[i]===undefined)args[i]='';
    return replacement.apply(undefined,args);
  });
};
var __host = (function () {
  const data=JSON.parse(__initial), fields=Object.create(null), names=[], journal=[], prefixIndex=Object.create(null), formatFields=new Set(), dirtyFields=new Set(), removedFields=new Set();
  const timers=new Map(), menus={}, gaps=[], errors=[], printJobs=[], attachmentExports=[], xfdfImports=[], launchedUrls=[], assigning=new Set(), formatDirty=new Set(), formatting=new Set();
  let clock=0, timerId=0, calculating=false, pending=false, revision=0, orderRev=0, importBatch=0, importActive=0, paneState='', startupLoad=true;
  const applicationState=globalThis.__nativeApplicationState||(globalThis.__nativeApplicationState={});
  const iconTokens=applicationState.iconTokens||(applicationState.iconTokens=new WeakSet());
  const assetIcons=applicationState.assetIcons||(applicationState.assetIcons=new WeakMap());
  const docIcons=new Map();
  function docIconToken(key,field){let token=docIcons.get(key);if(!token){token=Object.freeze({field,face:0});docIcons.set(key,token);}return token;}
  function assetIconToken(asset){let token=assetIcons.get(asset);if(!token){token=Object.freeze({asset});assetIcons.set(asset,token);}return token;}
  const iconImports=[];
  const consoleState=applicationState.console||(applicationState.console={visible:false,messages:[]});
  const unsupportedErrors=globalThis.__nativeApplicationState?(globalThis.__nativeApplicationState.unsupportedErrors||(globalThis.__nativeApplicationState.unsupportedErrors=new WeakSet())):new WeakSet();
  function unsupported(name) { gaps.push(name);const error=Error('Unsupported Acrobat API: '+name);unsupportedErrors.add(error);throw error; }
  function safeExceptionText(value){try{return String(value)}catch(_){return '[unprintable thrown value]'}}
  function gap(name) { if(gaps.indexOf(name)<0)gaps.push(name); }
  // Serialized state is stored in PDF text fields, which normalize literal
  // NBSP and line separators. Quote UTF-16 units so evaluating saved state
  // restores string values and property names without transport damage.
  const NON_ASCII_RE=/[\u007f-\uffff]/,NON_ASCII_G=/[\u007f-\uffff]/g;
  function sourceString(value){const s=JSON.stringify(value);return NON_ASCII_RE.test(s)?__nativeReplace.call(s,NON_ASCII_G,ch=>'\\u'+ch.charCodeAt(0).toString(16).padStart(4,'0')):s;}
  function source(v, seen) {
    if(v===undefined)return 'undefined'; if(v===null)return 'null';
    const t=typeof v;
    if(t==='string')return sourceString(v);
    if(t==='boolean')return v?'true':'false';
    if(t==='number')return JSON.stringify(v);
    if(t==='function')return v.toString();
    if(v instanceof RegExp)return v.toString();
    if(v instanceof Date)return '(new Date('+v.getTime()+'))';
    if(v instanceof Error){errors.push({stage:'original-caught-exception',error:String(v),stack:v.stack});return '(new '+v.name+'('+sourceString(v.message)+'))'}
    if(t!=='object')return JSON.stringify(v);
    seen=seen||new Set();if(seen.has(v))throw Error('cyclic toSource');
    seen.add(v);
    let out;
    if(Array.isArray(v)){
      out='['+v.map(x=>source(x,seen)).join(',')+']';
    }else{
      const keys=Object.keys(v),n=keys.length,parts=new Array(n);
      for(let i=0;i<n;i++){const k=keys[i];parts[i]=sourceString(k)+':'+source(v[k],seen);}
      out='({'+parts.join(',')+'})';
    }
    seen.delete(v);return out;
  }
  Object.defineProperty(Object.prototype,'toSource',{value:function(){return source(this)},configurable:true});
  function displayFlags(value,old){value=Number(value);if(![0,1,2,3].includes(value))throw Error('Invalid field display');return (old&~(2|4|32))|({0:4,1:6,2:0,3:36})[value];}
  function widgetDisplay(f,index){const w=f._widgets[index];if(!w||w.flags===undefined)return f._fallbackDisplay;const flags=w.flags;return flags&2?1:flags&32?3:flags&4?0:2;}
  function setWidgetDisplay(f,index,value){const w=f._widgets[index];if(!w)throw Error('Invalid widget index');const next=displayFlags(value,w.flags===undefined?displayFlags(f._fallbackDisplay,4):w.flags);if(next!==w.flags){w.flags=next;dirtyFields.add(f.name);revision++;}}
  function widgetRect(f,index){const w=f._widgets[index],r=w&&w.rect;if(!w||w.page<0||!r||r.length!==4)return invalidFieldGet();const fixed=v=>Math.round(v*65536)/65536;return [fixed(r[0]),fixed(Math.max(r[1],r[3])),fixed(r[2]),fixed(Math.min(r[1],r[3]))];}
  function setWidgetRect(f,index,r){if(!Array.isArray(r)||r.length!==4||r.some(v=>!Number.isFinite(Number(v))))throw Error('Invalid field rectangle');const w=f._widgets[index];if(!w)throw Error('Invalid widget index');if(w.page<0){const e=new Error('Set not possible, invalid or unknown.');e.name='InvalidSetError';throw e;}const next=[Number(r[0]),Math.min(Number(r[1]),Number(r[3])),Number(r[2]),Math.max(Number(r[1]),Number(r[3]))];if(!sameJson(w.rect,next)){w.rect=next;dirtyFields.add(f.name);revision++;}}
  function copyData(v){
    if(v===null||typeof v!=='object')return typeof v==='number'&&!Number.isFinite(v)?null:v;
    if(typeof v.toJSON==='function')return copyData(v.toJSON());
    if(v instanceof String)return String(v);
    if(v instanceof Number){const n=Number(v);return Number.isFinite(n)?n:null;}
    if(v instanceof Boolean)return v.valueOf();
    if(Array.isArray(v)){
      const n=v.length,a=new Array(n);
      for(let i=0;i<n;i++){const x=v[i];a[i]=(x===undefined||typeof x==='function'||typeof x==='symbol')?null:copyData(x);}
      return a;
    }
    const o={};
    for(const k in v){
      if(!Object.prototype.hasOwnProperty.call(v,k))continue;
      const x=v[k];
      if(x===undefined||typeof x==='function'||typeof x==='symbol')continue;
      o[k]=copyData(x);
    }
    return o;
  }
  function sameJson(a,b){
    if(a===b)return true;
    if(!a||!b||typeof a!=='object'||typeof b!=='object')return false;
    if(Array.isArray(a)){if(!Array.isArray(b)||a.length!==b.length)return false;for(let i=0;i<a.length;i++)if(!sameJson(a[i],b[i]))return false;return true;}
    if(Array.isArray(b))return false;
    const ka=Object.keys(a),kb=Object.keys(b);if(ka.length!==kb.length)return false;
    for(let i=0;i<ka.length;i++){const k=ka[i];if(!Object.prototype.hasOwnProperty.call(b,k)||!sameJson(a[k],b[k]))return false;}
    return true;
  }
  function indexFieldName(n){
    let dot=n.indexOf('.');
    while(dot>=0){
      const p=n.slice(0,dot);
      let list=prefixIndex[p];
      if(!list)prefixIndex[p]=list=[];
      list.push(n);
      dot=n.indexOf('.',dot+1);
    }
  }
  function unindexFieldName(n){
    let dot=n.indexOf('.');
    while(dot>=0){
      const p=n.slice(0,dot);
      const list=prefixIndex[p];
      if(list){
        const idx=list.indexOf(n);
        if(idx>=0)list.splice(idx,1);
        if(!list.length)delete prefixIndex[p];
      }
      dot=n.indexOf('.',dot+1);
    }
  }
  function sameRich(a,b){
    if(a===b)return true;
    const al=a?a.length:0,bl=b?b.length:0;
    if(!al&&!bl)return true;
    if(al!==bl)return false;
    for(let i=0;i<al;i++){
      const sa=a[i],sb=b[i];
      if(sa===sb)continue;
      if(!sa||!sb||typeof sa!=='object'||typeof sb!=='object')return false;
      const ka=Object.keys(sa),kb=Object.keys(sb);
      if(ka.length!==kb.length)return false;
      for(let j=0;j<ka.length;j++){
        const k=ka[j];
        if(!Object.prototype.hasOwnProperty.call(sb,k))return false;
        const va=sa[k],vb=sb[k];
        if(k==='text'){if(String(va).replace(/\r\n|\r|\n/g,'\r')!==String(vb).replace(/\r\n|\r|\n/g,'\r'))return false;}
        else if(!sameJson(va,vb))return false;
      }
    }
    return true;
  }
  function invalidFieldGet(){const e=new Error('Get not possible, invalid or unknown.');e.name='InvalidGetError';throw e;}
  function richStyleColor(value){if(!Array.isArray(value))throw Error('Invalid text color');let rgb;if(value[0]==='RGB'&&value.length===4)rgb=value.slice(1);else if(value[0]==='G'&&value.length===2)rgb=[value[1],value[1],value[1]];else return unsupported('Field.defaultStyle color '+value[0]);if(rgb.some(v=>!Number.isFinite(Number(v))))throw Error('Invalid text color');return ['RGB',...rgb.map(v=>Math.round(Math.round(Math.max(0,Math.min(1,Number(v)))*255)/255*65536)/65536)];}
  function textValue(f,value){let text=String(value);if(/[\u00a0\ufb01\ufb02]/.test(text))text=__normalizePdfText(text);return text.replace(/\r\n|\r|\n/g,f.multiline?'\r':' ');}
  function richChanges(value){return (String(value).match(/[^\r]*\r|[^\r]+$/g)||[]).map(text=>({changeMarker:true,text}));}
  function richImportText(spans){return spans.map(span=>String(span.text||'')+(span.endParagraph&&!/[\r\n]$/.test(span.text)?'\r':'')).join('');}
  function richText(spans){return (spans||[]).map(span=>span.text===undefined?'':String(span.text)).join('');}
  function richDecorations(span){
    // Reader accepts literal booleans and its named underline modes, rather
    // than generic truthiness. Explicit none retains an empty-string property.
    if(span.underline===true)span.underline='underline';
    else if(span.underline==='none'){span.underline='';span.strikethrough=span.strikethrough===true;}
    else if(!['underline','double','word'].includes(span.underline))delete span.underline;
    if(span.strikethrough!==true&&span.underline!=='')delete span.strikethrough;
    return span;
  }
  function normalizeRich(f,input){
    if(!Array.isArray(input))return [];
    const result=[];
    for(let i=0;i<input.length;i++){
      const item=input[i];if(!item||typeof item!=='object'||Array.isArray(item))throw Error('Invalid rich span');
      const span=Object.assign(copyData(f._defaultStyle),richDecorations(copyData(item)));delete span.changeMarker;
      for(const key of ['textSize','linespacing'])if(typeof span[key]==='number'&&Number.isFinite(span[key]))span[key]=__roundRichMetric(span[key]);
      span.text=textValue(f,item.text===undefined?'':item.text);
      if(!span.endParagraph||i===input.length-1)delete span.endParagraph;
      if(item.textColor){let rgb;if(item.textColor[0]==='RGB')rgb=item.textColor.slice(1);else if(item.textColor[0]==='G')rgb=[item.textColor[1],item.textColor[1],item.textColor[1]];else return unsupported('Field.richValue color '+item.textColor[0]);span.textColor=['RGB',...rgb.map(v=>Math.round(Math.floor(Math.floor(Math.max(0,Math.min(1,Number(v)))*65536)/65536*255)/255*65536)/65536)];}
      if(span.text||span.endParagraph){const previous=result[result.length-1];const style=s=>{const v=copyData(s);delete v.text;return v;};if(previous&&!previous.endParagraph&&!span.endParagraph&&sameRich([style(previous)],[style(span)]))previous.text+=span.text;else result.push(span);}
    }
    return result;
  }
  function formatResult(f,e){
    const rich=f.richText?(e._valueWritten?null:e._richWritten?normalizeRich(f,e._richData):copyData(e._richData)):undefined;
    const signature=JSON.stringify([String(e.value),rich]);
    // Retain the last display signature across value commits, which invalidate
    // the Format cache even when the canonical value itself is unchanged.
    if(f._formatSignature!==undefined&&f._formatSignature!==signature||rich==null&&String(e.value)!==f.valueAsString)f._appearanceDirty=true;
    if(!sameJson(f._formatted,e.value)||!sameJson(f._formattedRichValue,rich))revision++;
    f._formatSignature=signature;f._formatted=e.value;f._formattedRichValue=rich;dirtyFields.add(f.name);
  }
  function reformat(f,duringCalculation=false){if(!f._actions.F||(calculating&&!duringCalculation)||formatting.has(f.name))return;formatting.add(f.name);formatDirty.delete(f.name);try{formatResult(f,eventRun(f,'F',f.value));}finally{formatting.delete(f.name);}}
  function fieldFontInfo(f,font){if(font===f._xTextFont)return {family:f._initialStyle.fontFamily[0],weight:f._initialStyle.fontWeight,style:f._initialStyle.fontStyle};const suffix=/(?:-)?(BoldItalic|BoldOblique|Bold|Italic|Oblique)$/.exec(font);let family=suffix?font.slice(0,suffix.index):font;family=({'SegoeUI':'Segoe UI','Times-Roman':'Times'})[family]||family;return {family,weight:suffix&&/Bold/.test(suffix[1])?700:400,style:suffix&&/Italic|Oblique/.test(suffix[1])?'italic':'normal'};}
  function fieldFontName(f,style){const family=style.fontFamily[0],bold=Number(style.fontWeight)>=600,italic=/italic|oblique/i.test(style.fontStyle);if(family===f._initialStyle.fontFamily[0]&&Number(style.fontWeight)===Number(f._initialStyle.fontWeight)&&style.fontStyle===f._initialStyle.fontStyle)return f._xTextFont;if(family==='Helvetica'||family==='Courier')return family+(bold||italic?'-'+(bold?'Bold':'')+(italic?'Oblique':''):'');if(family==='Times')return 'Times-'+(bold?(italic?'BoldItalic':'Bold'):(italic?'Italic':'Roman'));const base=family==='Segoe UI'?'SegoeUI':family;if(bold||italic)gap('Field.defaultStyle nonstandard font face mapping');return base+(bold||italic?'-'+(bold?'Bold':'')+(italic?'Italic':''):'');}
  const NUM_RE=/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?$/i;
  const FieldProto={
    get valueAsString(){return String(this._raw)},
    get numItems(){return this.items.length},
    getItemAt(i,exportValue){let v=this.items[i];return Array.isArray(v)?v[exportValue?0:1]:v},
    setItems(items){const next=items.slice();if(!sameJson(this.items,next)){dirtyFields.add(this.name);revision++;}this.items=next},
    clearItems(){if(this.items.length){dirtyFields.add(this.name);revision++;}this.items=[]},
    insertItemAt(label,exp,i){this.items.splice(i===undefined?this.items.length:i,0,exp===undefined?label:[exp,label]);dirtyFields.add(this.name);revision++},
    deleteItemAt(i){const removed=this.items.splice(i,1);if(removed.length){dirtyFields.add(this.name);revision++}},
    checkThisBox(i,on){this.value=on?(this.exportValues[i]||'Yes'):'Off'},
    isBoxChecked(i){return String(this.value)===(this.exportValues[i]||'Yes')?1:0},
    setAction(type,code){
      const key=({Calculate:'C',Validate:'V',Keystroke:'K',Format:'F',MouseUp:'U',MouseDown:'D',OnFocus:'Fo',OnBlur:'Bl'})[type];
      if(!key)return unsupported('Field.setAction '+type);
      code=String(code);
      const n=this.name;
      if(key==='C'){const index=data.order.indexOf(n);if(code&&index<0){data.order.push(n);orderRev++;revision++;}else if(!code&&index>=0){data.order.splice(index,1);orderRev++;revision++;}}
      if(key==='F'){if(code)formatFields.add(n);else formatFields.delete(n);}
      if(this._actions[key]!==code){this._actions[key]=code;this._modifiedActions=this._modifiedActions||{};this._modifiedActions[key]=code;dirtyFields.add(n);revision++;}
      for(const w of this._widgets)if(w.actions&&Object.prototype.hasOwnProperty.call(w.actions,key)){delete w.actions[key];dirtyFields.add(n);revision++;}
    },
    setFocus(){focusField(this.name);},
    getArray(){return [this]},
    browseForFileToSubmit(){if(this.type!=='text'||!(this._exportFlags&1048576))throw Error('File selection requires a file-select text field');if(typeof __browsePdf!=='function')return unsupported('Field.browseForFileToSubmit');const path=__browsePdf();if(path!==null)this.value=path;},
    buttonGetIcon(face=0){if(face!==0)return unsupported('Field.buttonGetIcon non-normal face');if(this._icon)return this._icon;return docIconToken(this._xIconKey?('hash:'+this._xIconKey):('field:'+this.name),this.name)},
    buttonSetIcon(icon,face=0){if(face!==0)return unsupported('Field.buttonSetIcon non-normal face');if(icon&&icon.asset&&iconTokens.has(icon.asset)){this._icon=assetIconToken(icon.asset);globalThis.dirty=true;dirtyFields.add(this.name);revision++;return;}if(!icon||typeof icon.field!=='string')return unsupported('Field.buttonSetIcon external icon');this._icon=Object.isFrozen(icon)?icon:Object.freeze(Object.assign({},icon));dirtyFields.add(this.name);revision++},
    buttonImportIcon(cPath,nPage=0){if(this.type!=='button')return unsupported('Field.buttonImportIcon on non-pushbutton');if(typeof __iconImport!=='function')return unsupported('Field.buttonImportIcon');if(cPath&&typeof cPath==='object'){nPage=cPath.nPage===undefined?0:cPath.nPage;cPath=cPath.cPath;}const result=JSON.parse(__iconImport(JSON.stringify({path:cPath===undefined?null:String(cPath),page:Number(nPage)})));iconImports.push({field:this.name,code:result.code,reason:result.reason});if(result.code===0){const asset=Object.freeze(result.asset);iconTokens.add(asset);this._icon=assetIconToken(asset);globalThis.dirty=true;dirtyFields.add(this.name);revision++;}return result.code;},
    buttonSetCaption(c,face=0){if(![0,1,2].includes(face))throw Error('Invalid button face');this._captions=this._captions||{};this._captions[face]=String(c);if(face===0)this._caption=String(c);dirtyFields.add(this.name);revision++},
    buttonGetCaption(face=0){return this._captions&&this._captions[face]!==undefined?this._captions[face]:this._caption===undefined?this._xCaption:this._caption},
    _importValue(value,spans){const previous=this._importInput;this._importInput={spans};try{this.value=value}finally{this._importInput=previous}},
  };
  function ensureStyleOwned(f){if(f._defaultStyle===f._initialStyle)f._defaultStyle=copyData(f._initialStyle);return f._defaultStyle;}
  Object.defineProperties(FieldProto,{
    defaultStyle:{enumerable:true,
      get(){if(this._kind!=='Tx'||!this._richText)return invalidFieldGet();return copyData(this._defaultStyle)},
      set(v){if(this._kind!=='Tx'||!this._richText)return unsupported('Field.defaultStyle assignment on plain field');if(!v||typeof v!=='object'||Array.isArray(v))throw Error('Invalid default style');const next=Object.assign({alignment:'left',fontFamily:['Helvetica'],fontStretch:'normal',fontStyle:'normal',fontWeight:400,textColor:['RGB',0,0,0],textSize:12},copyData(v));if(!Array.isArray(next.fontFamily)||!next.fontFamily.length||!Number.isFinite(Number(next.textSize))||Number(next.textSize)<0||!['left','center','right'].includes(next.alignment))throw Error('Invalid default style');next.textColor=richStyleColor(next.textColor);for(const key of ['underline','strikethrough']){if(next[key]===true||typeof next[key]==='number'&&next[key]!==0||next[key]==='true'||next[key]==='1')next[key]=key==='underline'?'underline':true;else delete next[key];}const prevStyle=copyData(this._defaultStyle);const font=fieldFontName(this,next);this._styleBatch=true;try{this.textSize=Object.prototype.hasOwnProperty.call(v,'textSize')?Number(next.textSize):0;this.textFont=font;this.textColor=Object.prototype.hasOwnProperty.call(v,'textColor')?next.textColor:['G',0];this.alignment=next.alignment;this._defaultStyle=next;}finally{this._styleBatch=false;}if(!sameJson(prevStyle,next)){dirtyFields.add(this.name);revision++;}reformat(this);}
    },
    textSize:{enumerable:true,get(){return this._textSize},set(v){const next=Number(v);if(!Number.isFinite(next)||next<0)throw Error('Invalid text size');if(next!==this._textSize){dirtyFields.add(this.name);revision++;}this._textSize=next;ensureStyleOwned(this).textSize=next;if(!this._styleBatch)reformat(this);}},
    textFont:{enumerable:true,get(){return this._textFont},set(v){const next=String(v);if(next!==this._textFont){dirtyFields.add(this.name);revision++;}this._textFont=next;const info=fieldFontInfo(this,next),st=ensureStyleOwned(this);st.fontFamily=[info.family,...st.fontFamily.slice(1)];st.fontWeight=info.weight;st.fontStyle=info.style;if(!this._styleBatch)reformat(this);}},
    richText:{enumerable:true,get(){return this._richText},set(v){const next=!!v;if(next!==this._richText){dirtyFields.add(this.name);revision++;}this._richText=next;if(next)this.value=this.valueAsString;else reformat(this);}},
    textColor:{enumerable:true,get(){return copyData(this._colors.textColor)},set(v){const next=copyData(v);const styleColor=richStyleColor(next);if(!sameJson(next,this._colors.textColor)){dirtyFields.add(this.name);revision++;}this._colors.textColor=next;ensureStyleOwned(this).textColor=styleColor;if(!this._styleBatch)reformat(this);}},
    fillColor:{enumerable:true,get(){return copyData(this._colors.fillColor)},set(v){const next=copyData(v);if(!sameJson(next,this._colors.fillColor)){dirtyFields.add(this.name);revision++;}this._colors.fillColor=next;}},
    strokeColor:{enumerable:true,get(){return copyData(this._colors.strokeColor)},set(v){const next=copyData(v);if(!sameJson(next,this._colors.strokeColor)){dirtyFields.add(this.name);revision++;}this._colors.strokeColor=next;}},
    alignment:{enumerable:true,get(){return this._alignment},set(v){const next=String(v);if(!['left','center','right'].includes(next))throw Error('Invalid alignment');if(next!==this._alignment){dirtyFields.add(this.name);revision++;}this._alignment=next;ensureStyleOwned(this).alignment=next;if(!this._styleBatch)reformat(this);}},
    lineWidth:{enumerable:true,get(){return this._lineWidth},set(v){const next=Number(v);if(!Number.isFinite(next)||next<0)throw Error('Invalid line width');if(next!==this._lineWidth){dirtyFields.add(this.name);revision++;}this._lineWidth=next;}},
    borderStyle:{enumerable:true,get(){return this._borderStyle},set(v){const next=String(v);if(next!==this._borderStyle){dirtyFields.add(this.name);revision++;}this._borderStyle=next;}},
    userName:{enumerable:true,get(){return this._userName},set(v){const next=String(v);if(this._userName!==next){dirtyFields.add(this.name);revision++;}this._userName=next;}},
    submitName:{enumerable:true,get(){return this._submitName},set(v){const next=String(v);if(this._submitName!==next){dirtyFields.add(this.name);revision++;}this._submitName=next;}},
    display:{enumerable:true,get(){return widgetDisplay(this,0)},set(v){displayFlags(v,4);const next=Number(v);if(!this._widgets.length&&this._fallbackDisplay!==next){dirtyFields.add(this.name);revision++;}this._fallbackDisplay=next;for(let i=0;i<this._widgets.length;i++)setWidgetDisplay(this,i,v);}},
    readonly:{enumerable:true,get(){return this._readonly},set(v){const next=!!v;if(this._readonly!==next){dirtyFields.add(this.name);revision++;}this._readonly=next;}},
    multiline:{enumerable:true,get(){return this._multiline},set(v){const next=!!v;if(this._multiline!==next){dirtyFields.add(this.name);revision++;}this._multiline=next;}},
    editable:{enumerable:true,get(){return this.type==='combobox'&&!!(this._exportFlags&262144)},set(v){if(this.type!=='combobox')return unsupported('Field.editable on non-combobox');const next=v?(this._exportFlags|262144):(this._exportFlags&~262144);if(next!==this._exportFlags){this._exportFlags=next;dirtyFields.add(this.name);revision++;}}},
    richValue:{enumerable:true,
      get(){if(this._kind!=='Tx'||!this._richText)return invalidFieldGet();return copyData(this._richRaw)},
      set(v){if(this._kind!=='Tx'||!this._richText)return unsupported('Field.richValue assignment on plain field');if(typeof v==='string'){reformat(this);return;}if(!Array.isArray(v))return unsupported('Field.richValue non-array assignment');const previous=this._richInput,wasSetting=this._settingRich;this._richInput=copyData(v);this._settingRich=true;try{this.value=v.map(span=>textValue(this,span.text===undefined?'':span.text)).join('');}finally{this._richInput=previous;this._settingRich=wasSetting;}}
    },
    value:{enumerable:true,
      get(){return this._kind!=='Btn'&&typeof this._raw==='string'&&NUM_RE.test(this._raw)?Number(this._raw):this._raw},
      set(v){
        const f=this,n=f.name,xKind=f._kind,xFlags=f._exportFlags;
        if(v===undefined||v===null||(typeof v==='object'&&!(xKind==='Ch'&&xFlags&2097152&&Array.isArray(v))))v=String(v);
        if(xKind==='Btn'&&!(xFlags&65536)&&v==='')v='Off';
        if(typeof v==='string'&&xKind==='Tx')v=textValue(f,v);
        if(!f._richText&&!f._importInput&&String(f._raw)===String(v)){reformat(f,calculating&&globalThis.event&&event.name==='Calculate'&&event.target!==f);return;}
        if(data.trace&&data.trace.includes(n))__log(n+': '+String(f._raw)+' -> '+String(v)+'\n'+new Error().stack);
        const nested=assigning.has(n),crossCalculation=calculating&&globalThis.event&&event.type==='Field'&&event.target!==f;
        if(nested&&!crossCalculation){const nextRich=f._richText?normalizeRich(f,[{text:String(v)}]):null;const changed=f._raw!==v||!!(nextRich&&!sameJson(nextRich,f._richRaw));if(changed){formatDirty.add(n);dirtyFields.add(n);revision++;f._raw=v;if(nextRich)f._richRaw=nextRich;f._formatted=undefined;f._formattedRichValue=undefined;}return}
        assigning.add(n);
        try {const original=v,text=String(v),input=f._settingRich?copyData(f._richInput):null;let k=eventRun(f,'K',text,undefined,f._richText?(f._importInput?(f._importInput.spans!==null?copyData(f._importInput.spans):(text?richChanges(text):null)):(f._settingRich?copyData(f._richRaw):(text?richChanges(text):null))):null);if(!k.rc){reformat(f);return;}let e=eventRun(f,'V',k.value,undefined,k._richData);if(e.rc){let committed=(f.type==='text'&&!f._richText&&f._actions.V&&!e._valueWritten)||String(e.value)===text?original:e.value;let spans;if(f._richText){if(e._valueWritten||k._valueWritten){spans=normalizeRich(f,[{text:String(e.value)}]);}else if(e._richWritten){spans=normalizeRich(f,e._richData);committed=textValue(f,richText(spans));}else if(f._importInput&&f._importInput.spans!==null){spans=copyData(f._importInput.spans);committed=textValue(f,richImportText(spans));}else {spans=normalizeRich(f,f._settingRich?input:[{text:String(e.value)}]);if(f._settingRich)committed=textValue(f,richText(spans));}}if(String(f._raw)!==String(committed))formatDirty.add(n);if(f._raw!==committed||spans&&!sameJson(spans,f._richRaw))revision++;if(spans&&!sameJson(spans,f._richRaw))gap('Field.richValue appearance/persistence');f._raw=committed;if(spans)f._richRaw=spans;f._formatted=undefined;f._formattedRichValue=undefined;dirtyFields.add(n);if(globalThis.event&&event.target===f&&event.name==='Calculate')event.value=committed;if(globalThis.calculate&&globalThis.app&&app.calculate&&!calculating&&!importBatch)calculateNow();reformat(f,crossCalculation);}else if(formatDirty.has(n)){reformat(f,crossCalculation);}} finally{if(!nested)assigning.delete(n)}
      }
    },
    rect:{get(){return widgetRect(this,0)},set(r){setWidgetRect(this,0,r)}},
    currentValueIndices:{
      get(){const items=this.items;if(!items.length)return this._exportFlags&2097152?[]:-1;const values=Array.isArray(this.value)?this.value:[this.value];const found=[];for(let i=0;i<items.length;i++){const exp=String(this.getItemAt(i,true));for(let j=0;j<values.length;j++){if(String(values[j])===exp){found.push(i);break;}}}return this._exportFlags&2097152?found:found.length?found[0]:-1},
      set(v){const ids=Array.isArray(v)?v:[v];if(ids.some(i=>!Number.isInteger(Number(i))||Number(i)<0||Number(i)>=this.items.length))throw Error('Invalid choice index');this.value=this._exportFlags&2097152?ids.map(i=>this.getItemAt(Number(i),true)):this.getItemAt(Number(ids[0]),true)}
    },
    page:{get(){const w=this._widgets;if(w.length===1)return w[0].page;if(!w.length)return -1;return w.map(x=>x.page)}},
    calcOrderIndex:{
      get(){return data.order.indexOf(this.name)},
      set(i){const before=data.order.slice();const old=data.order.indexOf(this.name);if(old>=0)data.order.splice(old,1);data.order.splice(Math.max(0,Number(i)||0),0,this.name);if(!sameJson(before,data.order)){orderRev++;revision++;}}
    }
  });
  function addField(n,x) {
    const xKind=x.kind,xFlags=x.flags,xTextFont=x.text_font||'Helvetica',xCaption=x.caption||'',xIconKey=x.icon_key;
    const align=['left','center','right'][x.alignment||0];
    const widgets=x.widgets;
    if(widgets.length){
      const defaultWFlags=displayFlags(x.display,4);
      for(let i=0;i<widgets.length;i++){if(widgets[i].flags===undefined)widgets[i].flags=defaultWFlags;}
    }
    const initialStyle=(x.rich_metadata&&x.rich_metadata.defaultStyle)||{alignment:align,fontFamily:[xTextFont],fontStretch:'normal',fontStyle:'normal',fontWeight:400,textColor:['RGB',0,0,0],textSize:x.text_size};
    const f=Object.create(FieldProto);
    Object.defineProperty(f,'name',{value:n,enumerable:true,writable:false,configurable:false});
    f._raw=x.value;f.defaultValue=x.default_value===undefined?'':x.default_value;f._userName=x.user_name||'';f._submitName=x.submit_name||'';
    f._kind=xKind;f._exportFlags=xFlags;
    f.type=xKind==='Tx'?'text':xKind==='Ch'?(xFlags&131072?'combobox':'listbox'):xKind==='Btn'?(xFlags&65536?'button':xFlags&32768?'radiobutton':'checkbox'):undefined;
    f._readonly=!!(xFlags&1);f._fallbackDisplay=x.display;f._textSize=x.text_size;f._textFont=xTextFont;f._xTextFont=xTextFont;
    f._xCaption=xCaption;f._xIconKey=xIconKey;f._multiline=!!(xFlags&4096);f._richText=xKind==='Tx'&&!!(xFlags&33554432);
    f._alignment=align;f._lineWidth=x.line_width===undefined?1:x.line_width;f._borderStyle=x.border_style||'solid';
    f.buttonPosition=0;f.buttonAlignX=50;f.buttonAlignY=50;
    f.items=x.items||[];f.exportValues=x.export_values||['Yes'];
    f._widgets=widgets;f._actions=x.actions||{};
    f._colors={textColor:x.text_color||['G',0],fillColor:x.fill_color||['T'],strokeColor:x.stroke_color||['T']};
    f._initialStyle=initialStyle;f._defaultStyle=initialStyle;f._styleBatch=false;
    f._richInput=undefined;f._settingRich=false;f._importInput=undefined;
    let richRaw=x.rich_value||(x.rich_metadata&&x.rich_metadata.spans)||[];
    if(f._richText&&!richRaw.length&&String(f._raw))richRaw=normalizeRich(f,[{text:String(f._raw)}]);
    f._richRaw=richRaw;f._initialRichRaw=richRaw;
    if(f._actions.F)formatFields.add(n);
    if(f._richText||xKind==='Ch'||f.items.length||Array.isArray(f._raw))dirtyFields.add(n);
    fields[n]=f;names.push(n);indexFieldName(n);return f;
  }
  for(const n of Object.keys(data.fields))addField(n,data.fields[n]);
  function spawn(template,index,rename,overlay){
    let t=data.templates&&data.templates[template];if(!t)throw Error('Unknown template '+template);
    if(t===true&&typeof __templateData==='function'){t=JSON.parse(__templateData(template));data.templates[template]=t;}
    if(overlay)return unsupported('Template.spawn overlay');
    index=index===undefined?0:Number(index);rename=rename===undefined?true:!!rename;
    if(!Number.isInteger(index)||index<0||index>globalThis.numPages)throw Error('Invalid spawn page index');

    const prefix=rename?'P'+index+'.'+template+'.':'';
    for(const n of Object.keys(t.fields))if(rename&&fields[prefix+n])throw Error('Duplicate template field '+prefix+n);
    for(const n of names)for(const w of fields[n]._widgets)if(w.page>=index){w.page++;dirtyFields.add(n);}
    for(const n of Object.keys(t.fields)){
      const x=copyData(t.fields[n]),base=fields[n];
      if(base){x.value=base.valueAsString;x.user_name=base.userName;x.submit_name=base.submitName;x.display=base.display;x.text_color=copyData(base.textColor);x.rich_value=copyData(base._richRaw);x.rich_metadata=Object.assign({},x.rich_metadata,{defaultStyle:copyData(base._defaultStyle),spans:copyData(base._richRaw)});}
      for(const w of x.widgets){if(base){const live=base._widgets.filter(source=>sameJson(source.id,w.id))[0];if(live&&live.flags!==undefined)w.flags=live.flags;}w.page=index;}
      if(rename){
        addField(prefix+n,x);
        if(base){fields[prefix+n]._formatted=base._formatted;fields[prefix+n]._formattedRichValue=copyData(base._formattedRichValue);}
      }else{if(!fields[n])throw Error('Missing shared template field '+n);fields[n]._widgets.push(...x.widgets);}
      // A template AP may predate its live value, including after reopening.
      // New widgets need appearances from the authoritative current display.
      fields[prefix+n]._appearanceDirty=true;
      dirtyFields.add(prefix+n);
      removedFields.delete(prefix+n);

    }
    for(const n of t.order)if(!data.order.includes(prefix+n)){data.order.push(prefix+n);orderRev++;}
    journal.push({op:'spawn',template,index,rename});globalThis.numPages++;globalThis.numFields=names.length;revision++;
  }
  function removeField(name){
    for(let i=names.length-1;i>=0;i--){let n=names[i];if(n===name||n.startsWith(name+'.')){names.splice(i,1);delete fields[n];unindexFieldName(n);formatFields.delete(n);dirtyFields.delete(n);removedFields.add(n);let c=data.order.indexOf(n);if(c>=0){data.order.splice(c,1);orderRev++;}}}
    journal.push({op:'removeField',name});globalThis.numFields=names.length;revision++;
  }
  function deletePages(first,last){
    const start=Number(typeof first==='object'?first.nStart:first===undefined?0:first),end=Number(typeof first==='object'?(first.nEnd===undefined?start:first.nEnd):last===undefined?start:last);
    if(!Number.isInteger(start)||!Number.isInteger(end)||start<0||end<start||end>=globalThis.numPages||end-start+1>=globalThis.numPages)throw Error('Invalid page deletion');
    for(let i=names.length-1;i>=0;i--){const n=names[i],f=fields[n],hadWidgets=f._widgets.length>0,origLen=f._widgets.length;f._widgets=f._widgets.filter(w=>w.page<start||w.page>end);let shifted=f._widgets.length!==origLen;for(const w of f._widgets)if(w.page>end){w.page-=end-start+1;shifted=true;}
      if(hadWidgets&&!f._widgets.length){names.splice(i,1);delete fields[n];unindexFieldName(n);formatFields.delete(n);dirtyFields.delete(n);removedFields.add(n);let c=data.order.indexOf(n);if(c>=0){data.order.splice(c,1);orderRev++;}}else if(shifted){dirtyFields.add(n);}}
    journal.push({op:'deletePages',start,end});globalThis.numPages-=end-start+1;globalThis.pageNum=Math.min(globalThis.pageNum,globalThis.numPages-1);globalThis.numFields=names.length;revision++;
  }
  function choiceItemMatch(f,value){
    if(f.type!=='combobox'&&f.type!=='listbox')return null;
    const target=String(value);
    for(const item of f.items){
      if(Array.isArray(item)){
        const exp=String(item[0]),label=String(item.length>1?item[1]:item[0]);
        if(exp===target||label===target)return {change:label,changeEx:exp};
      }else if(String(item)===target){
        return {change:target,changeEx:target};
      }
    }
    return null;
  }
  const EVENT_NAMES={C:'Calculate',V:'Validate',K:'Keystroke',F:'Format',U:'Mouse Up',D:'Mouse Down',Fo:'Focus',Bl:'Blur'};
  function eventRun(f,key,value,extra,richInput,widgetIndex) {
    let actionCode=f._actions[key];
    if(key==='D'||key==='U'||key==='Fo'||key==='Bl'||key==='E'||key==='X'){
      const idx=widgetIndex!==undefined?widgetIndex:(data.focus===f.name?(data.focusWidget||0):0);
      const w=f._widgets[idx];
      if(w&&w.actions&&Object.prototype.hasOwnProperty.call(w.actions,key))actionCode=w.actions[key];
    }
    const isValueEvent=key==='K'||key==='V'||key==='C'||key==='F';
    if(!actionCode){
      const evVal=isValueEvent?String(value):value;
      const rd=f._richText?(richInput===undefined?((key==='K'||key==='V')?(String(value)?richChanges(value):null):copyData(f._richRaw||[])):copyData(richInput)):null;
      return {rc:true,value:evVal,_valueWritten:false,_richWritten:false,_richData:rd};
    }
    let previous=globalThis.event;
    let eventValue=isValueEvent?String(value):value,valueWritten=false,richWritten=false;
    const initialRichRaw=f._richRaw;
    let richDataLoaded=false,richData=null;
    function getRichData(){
      if(!richDataLoaded){
        richDataLoaded=true;
        richData=richInput===undefined?((key==='K'||key==='V')?(String(value)?richChanges(value):null):copyData(initialRichRaw||[])):copyData(richInput);
      }
      return richData;
    }
    let e={target:f,targetName:f.name,source:importActive?null:(fields[data.focus]||f),name:EVENT_NAMES[key]||key,type:'Field',rc:true,willCommit:key==='K',change:'',selStart:0,selEnd:0,
      get value(){return eventValue},
      set value(v){if(isValueEvent){if(typeof v!=='string'&&typeof v!=='number'){const error=new Error('Set not possible, invalid or unknown.');error.name='InvalidSetError';throw error;}v=String(v);}eventValue=v;valueWritten=true;},
      get richValue(){if(f.type!=='text'||!f._richText||!isValueEvent)return invalidFieldGet();return copyData(getRichData())},
      set richValue(v){if(f.type!=='text'||!f._richText)return unsupported('Event.richValue on plain field');if(v!==null&&!Array.isArray(v))return unsupported('Event.richValue non-array assignment');richDataLoaded=true;richData=copyData(v);richWritten=true;},
    };
    if(extra)Object.assign(e,extra);
    Object.defineProperties(e,{_valueWritten:{get(){return valueWritten}},_richWritten:{get(){return richWritten}},_richData:{get(){return f._richText?copyData(getRichData()):null}}});
    globalThis.event=e;
    try {(0,eval)(actionCode);return e;}
    catch(err){let stack;try{stack=err==null?undefined:err.stack}catch(error){stack={getter_error:safeExceptionText(error)}}errors.push({stage:'field',field:f.name,event:key,error:safeExceptionText(err),stack:stack});if((key==='K'||key==='V'||key==='F')&&!unsupportedErrors.has(err))return e;throw err}
    finally {globalThis.event=previous;}
  }
  function calculateNow() {
    // Explicit calls do not override either calculation-enable flag. Display
    // delay is independent: enabled calculations still run while drawing waits.
    if(!globalThis.calculate||!app.calculate)return;
    if(calculating){pending=true;return}
    calculating=true;
    // A setter refreshes its own Format action. Calculation commits defer that
    // refresh until the pass finishes; unchanged fields do not run commit hooks.
    try {let passes=0; do {pending=false;for(const n of data.order){if(n&&typeof n==='object'&&Array.isArray(n.reference))continue;let f=fields[n];if(!f)throw Error('Missing calculation target '+n);if(f._actions.C){const e=eventRun(f,'C',f.value);if(e.rc)f.value=e.value;}}if(++passes>8)throw Error('calculation did not settle');}while(pending);if(formatFields.size){let builtOrderRev=orderRev,orderSet=new Set(data.order);for(const n of names.slice()){if(!formatFields.has(n))continue;if(builtOrderRev!==orderRev){builtOrderRev=orderRev;orderSet=new Set(data.order);}const f=fields[n];if(f&&f._actions.F&&(orderSet.has(n)||(formatDirty.has(n)&&typeof f.value==='number'&&!f._richText)))formatResult(f,eventRun(f,'F',f.value));}}formatDirty.clear();}finally{calculating=false}
  }
  // XFDF supplies incoming spans to K/V; direct richValue assignments expose
  // the previous spans instead. Validate each input shape before committing,
  // then defer automatic calculations until the document import is finished.
  function importXFDF(document) {
    if(document.cancelled){xfdfImports.push({cancelled:true});return;}
    const plan=[],ignored=[];
    for(const imported of document.fields){
      const f=fields[imported.name];if(!f){ignored.push(imported.name);continue;}
      if(!imported.values.length&&imported.rich_xml===null){if(f.type==='combobox'){plan.push({f,refresh:true});continue;}return unsupported('XFDF import field without a value: '+imported.name);}
      const spans=imported.rich_xml===null?null:JSON.parse(__xfdfRich(JSON.stringify({xml:imported.rich_xml,defaults:f._defaultStyle})));
      if(spans!==null&&!f.richText)return unsupported('XFDF rich import into a plain field: '+imported.name);
      if(imported.values.length>1&&!(f._exportFlags&2097152))return unsupported('XFDF multiple values for a single-value field: '+imported.name);
      const value=spans!==null?richImportText(spans):imported.values.length>1?imported.values:imported.values[0];
      plan.push({f,value,spans});
    }
    const before=revision,job={path:document.path,sha256:document.sha256,requested:document.fields.length,processed:0,ignored:ignored.length};
    xfdfImports.push(job);importActive++;importBatch++;let batchHeld=true;
    try{
      for(const item of plan){if(item.refresh)reformat(item.f);else item.f._importValue(item.value,item.spans);job.processed++;}
      importBatch--;batchHeld=false;
      if(!importBatch&&plan.length&&globalThis.calculate&&app.calculate&&!globalThis.delay)calculateNow();
      if(revision!==before)globalThis.dirty=true;
      job.changed=revision!==before;
    }catch(error){job.error=String(error);throw error;}
    finally{if(batchHeld)importBatch--;importActive--;}
  }
  function edit(n,v) {
    let f=fields[n];if(!f)throw Error('Unknown field '+n);if(f.readonly)throw Error('Read-only field '+n);
    data.focus=n;
    f.value=v;
    globalThis.dirty=true;return true;
  }
  function focusField(n,index){
    const f=n===null?null:fields[n];if(n!==null&&!f)throw Error('Unknown field '+n);
    if(f&&index===undefined){index=f._widgets.map(w=>w.page>=0).indexOf(true);if(index<0)index=0;}
    if(data.focus===n&&(!f||(data.focusWidget||0)===index))return;
    const previous=fields[data.focus],previousWidget=data.focusWidget||0;data.focus=null;data.focusWidget=0;
    if(previous)eventRun(previous,'Bl',previous.value,undefined,undefined,previousWidget);
    if(f){data.focus=n;data.focusWidget=index;const page=f._widgets[index]&&f._widgets[index].page;if(page>=0)globalThis.pageNum=page;eventRun(f,'Fo',f.value,undefined,undefined,index);}
  }
  // Applying the desktop editor completes a user edit, including leaving the
  // field. Programmatic edit/value assignment remains a separate operation.
  function userEdit(n,v){
    const index=data.focus===n?(data.focusWidget||0):undefined;
    focusField(n,index);edit(n,v);focusField(null);
    if(globalThis.calculate&&app.calculate)calculateNow();return true;
  }
  // Interactive popup selection on combobox/listbox fields fires a non-commit
  // Keystroke carrying change/changeEx before committing the selected export value.
  function selectChoice(n,v){
    const f=fields[n];if(!f)throw Error('Unknown field '+n);if(f.readonly)throw Error('Read-only field '+n);
    const match=choiceItemMatch(f,v);
    if(!match)throw Error('Choice item not offered by '+n+': '+v);
    const index=data.focus===n?(data.focusWidget||0):undefined;
    focusField(n,index);
    const k=eventRun(f,'K',f.valueAsString,{willCommit:false,change:match.change,changeEx:match.changeEx});
    if(!k.rc){focusField(null);return false;}
    f.value=match.changeEx;
    globalThis.dirty=true;
    focusField(null);
    if(globalThis.calculate&&app.calculate)calculateNow();
    return true;
  }
  function activate(n,index=0,modifiers={}){
    const f=fields[n];if(!f)throw Error('Unknown field '+n);focusField(n,index);
    const mouse={shift:!!modifiers.shift,modifier:!!modifiers.modifier};
    eventRun(f,'D',f.value,mouse,undefined,index);
    if(!f.readonly&&(f.type==='checkbox'||f.type==='radiobutton'))f.checkThisBox(index,f.type==='radiobutton'||!f.isBoxChecked(index));
    eventRun(f,'U',f.value,mouse,undefined,index);if(globalThis.calculate&&app.calculate)calculateNow();
  }
  function pageWidgets(page){const result=[];for(const n of names){const f=fields[n];f._widgets.forEach((w,index)=>{const display=widgetDisplay(f,index);if(w.page===page&&display!==1&&display!==3)result.push({name:n,index,rect:w.rect,type:f.type,readonly:f.readonly})})}return result;}
  function advance(ms) {
    const target=clock+ms;let count=0;
    while(true){let due=Array.from(timers.values()).filter(t=>t.at<=target).sort((a,b)=>a.at-b.at||a.id-b.id)[0];if(!due)break;
      if(count>=100)throw Error('timer budget exceeded');
      count++;clock=due.at;timers.delete(due.id);
      try{(0,eval)(due.code)}catch(e){errors.push({stage:'timer',code:due.code,error:String(e),stack:e.stack});throw e}
    }clock=target;
  }
  function execDialog(def) {

    const store={},enabled={},visible={},red={},controls=[];let ended=null,focus=null;
    // Acrobat popup-edit combos retain an option map for display, but store()
    // returns the selected key as text. Ordinary popups/lists return maps.
    function storedValues(){const result=JSON.parse(JSON.stringify(store));for(const c of controls){if(c.type==='edit_text'&&c.PopupEdit){const v=result[c.item_id];if(v&&typeof v==='object'){result[c.item_id]=c.SpinEdit?(Object.keys(v).filter(k=>Number(v[k])>0)[0]||''):'';}}}return result;}
    const dialog={load(x){for(const key of Object.keys(x)){const c=controls.filter(c=>c.item_id===key)[0],v=x[key];if(c&&c.type==='edit_text'&&c.PopupEdit&&((c.SpinEdit&&typeof v==='string')||(!c.SpinEdit&&v&&typeof v==='object'))){if(store[key]===undefined)store[key]='';continue;}store[key]=v;}},store:storedValues,enable(x){Object.assign(enabled,x)},visible(x){Object.assign(visible,x)},end(x){ended=x},
      setForeColorRed(id){red[String(id)]=true},focus(id){focus=id},setFocus(id){focus=id},insertEntryInList(o){for(const id of Object.keys(o))store[id]=Object.assign(store[id]||{},o[id])},removeAllEntriesFromList(id){store[id]={}},
    };
    // Reader constructs control values before initialize runs. Spin edits have
    // an intrinsic zero; plain/readonly edits ignore the descriptor's name.
    function collect(e){if(e.item_id){controls.push(e);if(e.type==='edit_text')store[e.item_id]=e.SpinEdit&&!e.PopupEdit&&!e.readonly?'0':'';else if(e.type==='static_text'||e.type==='link_text')store[e.item_id]=e.name===undefined?'':String(e.name);else if(e.type==='radio'||e.type==='check_box')store[e.item_id]=false;}(e.elements||[]).forEach(collect)}collect(def.description||{});
    if(def.initialize)def.initialize(dialog);
    function finish(result){if(def.destroy)def.destroy(dialog);return result;}
    for(let i=0;i<1000;i++) {
      const rendered=Object.assign({},store);
      for(const key of Object.keys(rendered)){const icon=iconData(rendered[key]);if(icon)rendered[key]=icon;}
      const reply=JSON.parse(__dialog(JSON.stringify({description:def.description,values:rendered,enabled,visible,red,focus})));
      if(reply.values)for(const key of Object.keys(reply.values)){if(!store[key]||typeof store[key].read!=='function')store[key]=reply.values[key];}
      const control=reply.event&&controls.filter(c=>c.item_id===reply.event)[0];if(control&&control.type==='radio'){for(const c of controls)if(c.type==='radio'&&c.group_id===control.group_id)store[c.item_id]=c.item_id===control.item_id;}
      if(reply.result==='other'){if(def.other)def.other(dialog);if(ended!==null)return finish(ended);continue;}
      if(reply.event){if(typeof def[reply.event]==='function')def[reply.event](dialog);if(ended!==null)return finish(ended);continue;}
      if(reply.result==='ok') {if(def.validate&&!def.validate(dialog))continue;if(def.ok)def.ok(dialog);if(ended!==null)return finish(ended);if(def.commit)def.commit(dialog);return finish('ok')}
      if(def.cancel)def.cancel(dialog);return finish('cancel');
    }throw Error('dialog interaction budget exceeded');
  }
  function command(code){const previous=globalThis.event;globalThis.event={type:'App',name:'Exec',target:globalThis,rc:true};try{return (0,eval)(code)}finally{globalThis.event=previous}}
  function invokeMenu(name){const m=menus[name];if(!m)throw Error('Unknown menu '+name);const previous=globalThis.event;globalThis.event={type:'App',name:'Exec',target:globalThis,rc:true};try{if(m.cEnable)(0,eval)(m.cEnable);if(event.rc)(0,eval)(m.cExec||m.cExpr||'')}finally{globalThis.event=previous}}
  function iconData(icon){if(!icon||typeof icon.read!=='function'||!icon.width||!icon.height)return null;const copy=Object.assign({},icon,{count:0}),argb=icon.read.call(copy,icon.width*icon.height*8);if(typeof argb!=='string'||argb.length!==icon.width*icon.height*8||!/^[0-9a-f]+$/i.test(argb))throw Error('Unsupported Acrobat icon stream');return {width:icon.width,height:icon.height,argb};}
  function menuItems(){const out=[];for(const name of Object.keys(menus)){const m=menus[name];if(!m.cExec&&!m.cExpr)continue;const previous=globalThis.event;globalThis.event={target:globalThis,type:'App',name:'Exec',rc:true};try{if(m.cEnable)(0,eval)(m.cEnable);const enabled=!!event.rc;event.rc=false;if(m.cMarked)(0,eval)(m.cMarked);out.push({name,label:m.cLabel||m.cUser||name,tooltip:m.cTooltext||'',enabled,marked:!!event.rc,icon:iconData(m.oIcon)})}finally{globalThis.event=previous}}return out;}
  function popup(items){
    const choices={},def={description:{name:'MPMB menu',elements:[]},initialize(dialog){dialog.enable(enabled)}};const enabled={};let count=0;
    function build(item){if(typeof item==='string')item={cName:item};if(!item||item.cName==='-')return null;const id='menu'+count++;enabled[id]=item.bEnabled!==false;
      if(item.oSubMenu)return {type:'cluster',item_id:id,name:item.cName,elements:item.oSubMenu.map(build).filter(Boolean)};
      choices[id]=item.cReturn===undefined?item.cName:item.cReturn;def[id]=function(dialog){dialog.end(id)};
      return {type:'button',item_id:id,name:(item.bMarked?'✓ ':'')+item.cName};
    }
    def.description.elements=items.map(build).filter(Boolean);const result=execDialog(def);return Object.prototype.hasOwnProperty.call(choices,result)?choices[result]:null;
  }
  return {activate,focusField,userEdit,selectChoice,pageWidgets,widgetDisplay,setWidgetDisplay,widgetRect,setWidgetRect,menuItems,popup,prefixChildren(p){return prefixIndex[p]},get revision(){return revision},markDirty(){revision++},recordError(e){errors.push(e)},fields,names,data,menus,gaps,errors,source,unsupported,gap,calculateNow,edit,advance,execDialog,invokeMenu,command,spawn,removeField,deletePages,importXFDF,
    consoleView(){return copyData(consoleState)},
    consoleVisible(visible){consoleState.visible=!!visible},
    consolePrint(message){consoleState.messages.push({document:data.file,text:message});__log(message)},
    consoleClear(){consoleState.messages.length=0},
    dataObjects(){return JSON.parse(JSON.stringify(data.attachments||[]))},
    exportDataObject(params){if(typeof params==='string')params={cName:params};const result=JSON.parse(__attachment(JSON.stringify(params)));attachmentExports.push(result);},
    print(params){const result=JSON.parse(__print(JSON.stringify({params,state:JSON.parse(__host.snapshot())})));printJobs.push(result);return undefined},
    finishStartupLoad(){startupLoad=false},
    ready(){
      let n=0;
      while(true){
        const list=Array.from(timers.values()).sort((a,b)=>a.at-b.at||a.id-b.id);
        const startup=list.filter(x=>x.startup)[0];
        if(startup){if(++n>100)throw Error('Document startup timers did not settle');advance(Math.max(0,startup.at-clock));continue;}
        if(globalThis.delay){
          const t=list[0];
          if(!t||++n>100)throw Error('Document calculations suspended without a resumable timer');
          advance(Math.max(0,t.at-clock));
          continue;
        }
        if((!globalThis.calculate||!app.calculate)&&list.length){
          if(++n>100)throw Error('Document calculations suspended without a resumable timer');
          advance(Math.max(0,list[0].at-clock));
          continue;
        }
        break;
      }
      return true;
    },
    snapshot(){const reserved=new Set(['__order','__structure','__bookmarks','__iconAssets','__fields','__dirty','__removed']);let o=Object.create(null),assets=Object.create(null),reservedFields=null;o.__structure=journal;o.__order=data.order;if(data.bookmarksChanged)o.__bookmarks=bookmarkRoot;for(let i=0;i<names.length;i++){const n=names[i],f=fields[n],val=Array.isArray(f._raw)?f._raw:String(f._raw),rich=f._richText;const entry={value:val,icon:f._icon&&f._icon.asset?{asset:f._icon.asset.id}:f._icon,caption:f._caption,captions:f._captions,actions:f._modifiedActions,widgets:f._widgets,currentValueIndices:f.items.length?f.currentValueIndices:(f._exportFlags&2097152?[]:-1),textSize:f._textSize,alignment:f._alignment,multiline:f._multiline,textColor:f._colors.textColor,fillColor:f._colors.fillColor,strokeColor:f._colors.strokeColor,lineWidth:f._lineWidth,borderStyle:f._borderStyle,textFont:f._textFont,richText:rich,rawRichValue:f._richRaw,richValueChanged:f._richRaw!==f._initialRichRaw&&!sameRich(f._richRaw,f._initialRichRaw),appearanceDirty:!!f._appearanceDirty,richValue:rich?(f._formattedRichValue===null?[]:(f._formattedRichValue===undefined?f._richRaw:f._formattedRichValue)):[],richRenderActive:!!rich&&f._formattedRichValue!==null,defaultStyle:f._defaultStyle,formatted:f._formatted===undefined?String(f._raw):f._formatted,display:widgetDisplay(f,0),userName:f._userName,submitName:f._submitName,readonly:f._readonly,editable:f.type==='combobox'&&!!(f._exportFlags&262144),items:f.items};if(reserved.has(n)){reservedFields=reservedFields||Object.create(null);reservedFields[n]=entry;}else o[n]=entry;if(f._icon&&f._icon.asset)assets[f._icon.asset.id]=f._icon.asset;}if(reservedFields)o.__fields=reservedFields;if(Object.keys(assets).length)o.__iconAssets=assets;return JSON.stringify(o)},
    snapshotDelta(){let dirty=Object.create(null),assets=Object.create(null);for(const n of dirtyFields){const f=fields[n];if(!f)continue;const val=Array.isArray(f._raw)?f._raw:String(f._raw),rich=f._richText;dirty[n]={value:val,icon:f._icon&&f._icon.asset?{asset:f._icon.asset.id}:f._icon,caption:f._caption,captions:f._captions,actions:f._modifiedActions,widgets:f._widgets,currentValueIndices:f.items.length?f.currentValueIndices:(f._exportFlags&2097152?[]:-1),textSize:f._textSize,alignment:f._alignment,multiline:f._multiline,textColor:f._colors.textColor,fillColor:f._colors.fillColor,strokeColor:f._colors.strokeColor,lineWidth:f._lineWidth,borderStyle:f._borderStyle,textFont:f._textFont,richText:rich,rawRichValue:f._richRaw,richValueChanged:f._richRaw!==f._initialRichRaw&&!sameRich(f._richRaw,f._initialRichRaw),appearanceDirty:!!f._appearanceDirty,richValue:rich?(f._formattedRichValue===null?[]:(f._formattedRichValue===undefined?f._richRaw:f._formattedRichValue)):[],richRenderActive:!!rich&&f._formattedRichValue!==null,defaultStyle:f._defaultStyle,formatted:f._formatted===undefined?String(f._raw):f._formatted,display:widgetDisplay(f,0),userName:f._userName,submitName:f._submitName,readonly:f._readonly,editable:f.type==='combobox'&&!!(f._exportFlags&262144),items:f.items};if(f._icon&&f._icon.asset)assets[f._icon.asset.id]=f._icon.asset;}const out={__structure:journal,__order:data.order,__removed:Array.from(removedFields),__dirty:dirty};if(data.bookmarksChanged)out.__bookmarks=bookmarkRoot;if(Object.keys(assets).length)out.__iconAssets=assets;return JSON.stringify(out)},
    timer(code,ms){let id=++timerId;timers.set(id,{id,code:String(code),at:clock+Math.max(1,Number(ms)||1),startup:startupLoad});return id},clear(id){timers.delete(id)},
    launchURL(url,newFrame=false){const target=String(url||'');if(!/^https?:\/\/[^\s\x00-\x1f]{1,4080}$/i.test(target))throw Error('Unsupported URL scheme: '+target);const record=typeof __launchUrl==='function'?JSON.parse(__launchUrl(target,!!newFrame)):{url:target,new_frame:!!newFrame,launched:false};launchedUrls.push(record);return undefined;},
    get pane(){return paneState},set pane(v){const next=String(v||'').toLowerCase();if(!['','bookmarks','thumbnails','layers','attachments','signatures'].includes(next))throw Error('Invalid document pane: '+v);paneState=next;},
    diagnostics(){return JSON.stringify({gaps,errors,repairs:[],printJobs,attachmentExports,xfdfImports,iconImports,launchedUrls,pane:paneState,console:consoleState,timers:timers.size,field_count:names.length,menus:Object.keys(menus)})}
  };
})();
var display={visible:0,hidden:1,noPrint:2,noView:3};
var color={transparent:['T'],black:['G',0],white:['G',1],red:['RGB',1,0,0],blue:['RGB',0,0,1],green:['RGB',0,1,0],ltGray:['G',0.75],gray:['G',0.5],dkGray:['G',0.25],convert(c){return c},equal(a,b){return JSON.stringify(a)===JSON.stringify(b)}};
var font={Helv:'Helvetica',HelvB:'Helvetica-Bold',HelvI:'Helvetica-Oblique',HelvBI:'Helvetica-BoldOblique',TiRo:'Times-Roman',Cour:'Courier',ZaDb:'ZapfDingbats'};
var border={s:'solid',d:'dashed',b:'beveled',i:'inset',u:'underline'};
var highlight={n:'none',i:'invert',p:'push',o:'outline'};
var position={textOnly:0,iconOnly:1,iconTextV:2,textIconV:3,iconTextH:4,textIconH:5,overlay:6};
var scaleWhen={always:0,never:1,tooBig:2,tooSmall:3},scaleHow={proportional:0,anamorphic:1};
var event={target:globalThis,name:'Open',type:'Doc',value:'',rc:true};
var console={println(s){__host.consolePrint(String(s));return true},show(){__host.consoleVisible(true)},clear(){__host.consoleClear()}};
var global=globalThis.__nativeApplicationGlobal||{};
var __appState=globalThis.__nativeApplicationState||{};
var __monitors=(function(){
  const list=[{rect:[0,0,1920,1080],workRect:[0,0,1920,1040],isPrimary:true,colorDepth:32}];
  const copy=()=>list.map(m=>({rect:m.rect.slice(),workRect:m.workRect.slice(),isPrimary:m.isPrimary,colorDepth:m.colorDepth}));
  for(const fn of ['primary','desktop','largest','tallest','widest','bestColor'])Object.defineProperty(list,fn,{value:copy});
  Object.defineProperty(list,'nonDesktop',{value:()=>[]});
  return list;
})();
var app={viewerType:'Reader',viewerVersion:26,formsVersion:26,platform:'UNIX',language:'ENU',calculate:true,runtimeHighlight:false,monitors:__monitors,
  execDialog:__host.execDialog,
  launchURL(url,newFrame=false){return __host.launchURL(url,newFrame)},
  listMenuItems(){return [{cName:'File',oChildren:[{cName:'Open'},{cName:'Save'},{cName:'SaveAs'},{cName:'Close'}]},{cName:'Edit',oChildren:[]},{cName:'View',oChildren:[]},{cName:'Window',oChildren:[]},{cName:'Help',oChildren:[]}];},
  setTimeOut(code,ms){return __host.timer(code,ms)},clearTimeOut(id){__host.clear(id)},
  setInterval(){return __host.unsupported('app.setInterval')},clearInterval(id){__host.clear(id)},
  alert(o,nIcon,nType,cTitle,oDoc,oCheckbox){if(typeof o!=='object'||o===null){o={cMsg:String(o),nIcon:nIcon===undefined?0:Number(nIcon),nType:nType===undefined?0:Number(nType)};if(cTitle!==undefined)o.cTitle=String(cTitle);if(oCheckbox)o.oCheckbox=oCheckbox;}if(/error/i.test(o.cTitle||''))__host.recordError({stage:'original-alert',error:o.cMsg,title:o.cTitle});const r=JSON.parse(__alert(JSON.stringify(o)));if(o.oCheckbox)o.oCheckbox.bAfterValue=!!r.checked;return r.button},
  response(question,title,defaultValue,password,label){const o=typeof question==='object'?question:{cQuestion:question,cTitle:title,cDefault:defaultValue,bPassword:password,cLabel:label};let answer=o.cDefault||'';const result=__host.execDialog({description:{name:o.cTitle||'MPMB response',elements:[{type:'static_text',name:o.cQuestion||''},{type:'edit_text',item_id:'answer',password:!!o.bPassword,char_width:50},{type:'ok_cancel'}]},initialize(d){d.load({answer:String(answer)})},commit(d){answer=d.store().answer}});return result==='ok'?answer:null},
  popUpMenuEx(...items){return __host.popup(items)},popUpMenu(...items){function convert(v){return Array.isArray(v)?{cName:v[0],oSubMenu:v.slice(1).map(convert)}:{cName:String(v)}}return __host.popup(items.map(convert))},
  addMenuItem(o){__host.menus[o.cName]=o},addSubMenu(o){__host.menus[o.cName]=o},
  addToolButton(o){__host.menus[o.cName]=o},removeToolButton(o){delete __host.menus[typeof o==='string'?o:o.cName]},
  removeMenuItem(n){delete __host.menus[n]},removeSubMenu(n){delete __host.menus[n]},
  execMenuItem(n){return __host.unsupported('app.execMenuItem '+n)},
  thermometer:{duration:100,value:0,text:undefined,begin(){this.text=''},end(){this.text=undefined}},
  openDoc(request){
    if(typeof __openDocument!=='function')return __host.unsupported('app.openDoc');
    const o=typeof request==='string'?{cPath:request}:request;
    if(!o||typeof o.cPath!=='string'||!o.cPath)throw Error('openDoc requires a PDF path');
    for(const key of Object.keys(o))if(!['cPath','oDoc','bHidden'].includes(key))return __host.unsupported('app.openDoc '+key);
    const opened=__openDocument(o.cPath,o.oDoc||null);
    if(!o.bHidden)__host.gap('Additional PDF documents currently open in the background; separate document windows are unsupported');
    return opened;
  },
  browseForDoc(o={}){if(o.bSave)return __host.unsupported('app.browseForDoc save picker');if(typeof __browsePdf!=='function')return __host.unsupported('app.browseForDoc');const path=__browsePdf();return path===null?null:{cPath:path}},
  get activeDocs(){return typeof __activeDocuments==='function'?__activeDocuments():[globalThis]},
};
for(const name of ['calculate','runtimeHighlight','runtimeHighlightColor']){
  if(!(name in __appState))__appState[name]=app[name];
  Object.defineProperty(app,name,{enumerable:true,get(){return __appState[name]},set(value){__appState[name]=name==='runtimeHighlightColor'?value:!!value}});
}
if(!__appState.thermometer)__appState.thermometer=app.thermometer;
app.thermometer=__appState.thermometer;
var MPMBImportFunctions_isInstalled=typeof __openDocument==='function';
function MPMBOpenFile(doc,path,relative){
  if(!MPMBImportFunctions_isInstalled)return __host.unsupported('MPMBOpenFile');
  global.docTo=doc;global.docFrom=app.openDoc(relative?{cPath:path,oDoc:doc}:path);doc.bringToFront();
}
function MPMBImportPage(){return __host.unsupported('MPMBImportPage');}
var util=(function(){
  const monthsFull=['January','February','March','April','May','June','July','August','September','October','November','December'];
  const monthsShort=['Jan','Feb','Mar','Apr','May','Jun','Jul','Aug','Sep','Oct','Nov','Dec'];
  const daysFull=['Sunday','Monday','Tuesday','Wednesday','Thursday','Friday','Saturday'];
  const daysShort=['Sun','Mon','Tue','Wed','Thu','Fri','Sat'];
  return {
    printf(fmt,...args){
      let i=0;
      return String(fmt).replace(/%((?:,[0-3]|[+0 #-])*)(\d*)(?:\.(\d+))?([dfsxX])/g,(m,rawFlags,width,prec,type)=>{
        let sep;
        const flags=rawFlags.replace(/,([0-3])/g,(_,d)=>{sep=d;return '';});
        const left=flags.includes('-'),alt=flags.includes('#'),w=Number(width)||0;
        let v=args[i++];
        if(type==='s'){const str=String(v);return left?str.padEnd(w,' '):str.padStart(w,' ');}
        const num=Number(v);
        if(type==='x'||type==='X'){
          const trunc=Math.trunc(num);
          let hex=Math.abs(trunc).toString(16);
          if(type==='X')hex=hex.toUpperCase();
          const prefix=(trunc<0?'-':'')+(alt&&trunc!==0?(type==='X'?'0X':'0x'):'');
          if(left)return (prefix+hex).padEnd(w,' ');
          if(flags.includes('0')&&w>prefix.length+hex.length)return prefix+hex.padStart(w-prefix.length,'0');
          return (prefix+hex).padStart(w,' ');
        }
        const neg=num<0,abs=Math.abs(num);
        const p=prec===undefined?6:Number(prec);
        let s=type==='d'?String(Math.trunc(abs)):abs.toFixed(p);
        if(type==='f'&&alt&&p===0&&!s.includes('.'))s+='.';
        if(sep!==undefined){
          const parts=s.split('.');
          if(sep==='0'||sep==='2')parts[0]=parts[0].replace(/\B(?=(\d{3})+(?!\d))/g,sep==='0'?',':'.');
          s=parts.join(sep==='2'||sep==='3'?',':'.');
        }
        const sign=neg?'-':flags.includes('+')?'+':flags.includes(' ')?' ':'';
        if(left)return (sign+s).padEnd(w,' ');
        if(flags.includes('0')&&w>sign.length+s.length)return sign+s.padStart(w-sign.length,'0');
        return (sign+s).padStart(w,' ');
      });
    },
    printd(fmt,date){
      const d=date instanceof Date?date:new Date();
      const pad=n=>String(n).padStart(2,'0');
      const h24=d.getHours(),h12=h24%12||12;
      return String(fmt).replace(/yyyy|yy|mmmm|mmm|mm|m|dddd|ddd|dd|d|HH|H|hh|h|MM|M|ss|s|tt|t/g,tok=>({
        yyyy:String(d.getFullYear()).padStart(4,'0'),yy:String(d.getFullYear()).slice(-2),
        mmmm:monthsFull[d.getMonth()],mmm:monthsShort[d.getMonth()],mm:pad(d.getMonth()+1),m:String(d.getMonth()+1),
        dddd:daysFull[d.getDay()],ddd:daysShort[d.getDay()],dd:pad(d.getDate()),d:String(d.getDate()),
        HH:pad(h24),H:String(h24),hh:pad(h12),h:String(h12),
        MM:pad(d.getMinutes()),M:String(d.getMinutes()),ss:pad(d.getSeconds()),s:String(d.getSeconds()),
        tt:h24<12?'am':'pm',t:h24<12?'a':'p'
      })[tok]);
    },
    scand(fmt,s){
      if(s===null||s===undefined)return null;
      const input=String(s).trim();if(!input)return null;
      const tokens=[],pattern=String(fmt).replace(/yyyy|yy|mmmm|mmm|mm|m|dddd|ddd|dd|d|HH|H|hh|h|MM|M|ss|s|tt|t|[\s]+|[-/\\^$*+?.()|[\]{}]/g,tok=>{
        if(/^\s+$/.test(tok))return '\\s+';
        if(tok==='yyyy'){tokens.push('yyyy');return '(\\d{4})';}
        if(tok==='yy'){tokens.push('yy');return '(\\d{2,4})';}
        if(tok==='mmmm'){tokens.push('mmmm');return '('+monthsFull.join('|')+')';}
        if(tok==='mmm'){tokens.push('mmm');return '('+monthsShort.join('|')+')';}
        if(tok==='mm'||tok==='m'){tokens.push('m');return '(\\d{1,2})';}
        if(tok==='dddd'){tokens.push('dddd');return '('+daysFull.join('|')+')';}
        if(tok==='ddd'){tokens.push('ddd');return '('+daysShort.join('|')+')';}
        if(tok==='dd'||tok==='d'){tokens.push('d');return '(\\d{1,2})';}
        if(tok==='HH'||tok==='H'){tokens.push('H');return '(\\d{1,2})';}
        if(tok==='hh'||tok==='h'){tokens.push('h');return '(\\d{1,2})';}
        if(tok==='MM'||tok==='M'){tokens.push('M');return '(\\d{1,2})';}
        if(tok==='ss'||tok==='s'){tokens.push('s');return '(\\d{1,2})';}
        if(tok==='tt'){tokens.push('tt');return '(am|pm)';}
        if(tok==='t'){tokens.push('t');return '([ap])';}
        return '\\'+tok;
      });
      const match=new RegExp('^'+pattern+'$','i').exec(input);
      if(!match)return null;
      let year=2000,month=1,day=1,hour=0,minute=0,second=0,hour12=null,meridiem=null;
      for(let idx=0;idx<tokens.length;idx++){
        const kind=tokens[idx],raw=match[idx+1];
        if(kind==='yyyy')year=Number(raw);
        else if(kind==='yy'){const n=Number(raw);year=raw.length<=2?(n>=50?1900+n:2000+n):n;}
        else if(kind==='mmmm'){month=monthsFull.map(x=>x.toLowerCase()).indexOf(raw.toLowerCase())+1;if(month<=0)return null;}
        else if(kind==='mmm'){month=monthsShort.map(x=>x.toLowerCase()).indexOf(raw.toLowerCase())+1;if(month<=0)return null;}
        else if(kind==='m')month=Number(raw);
        else if(kind==='d')day=Number(raw);
        else if(kind==='H')hour=Number(raw);
        else if(kind==='h')hour12=Number(raw);
        else if(kind==='M')minute=Number(raw);
        else if(kind==='s')second=Number(raw);
        else if(kind==='tt'||kind==='t')meridiem=raw.toLowerCase()[0];
      }
      if(hour12!==null){
        if(hour12<1||hour12>12)return null;
        if(meridiem==='p')hour=hour12===12?12:hour12+12;
        else if(meridiem==='a')hour=hour12===12?0:hour12;
        else hour=hour12%12;
      }
      if(month<1||month>12||day<1||day>31||hour>23||minute>59||second>59)return null;
      const out=new Date(year,month-1,day,hour,minute,second,0);
      out.setFullYear(year);
      if(out.getFullYear()!==year||out.getMonth()!==month-1||out.getDate()!==day)return null;
      return out;
    },
    readFileIntoStream(path){return JSON.parse(__file(path||''))},
    stringFromStream(stream){if(!stream||typeof stream.data!=='string')throw Error('Invalid text stream');return stream.data},
    iconStreamFromIcon(icon){if(!icon||typeof icon!=='object')throw Error('Invalid icon');if(typeof __iconStream!=='function')return __host.unsupported('util.iconStreamFromIcon');const data=JSON.parse(__iconStream(JSON.stringify(icon)));return {count:0,width:data.width,height:data.height,read(n){const start=this.count,end=n===undefined?data.argb.length:Math.min(data.argb.length,start+Math.max(0,Number(n)||0));this.count=end;return data.argb.slice(start,end);}};},
  };
})();
function __pdfInfoDate(value){
  const m=/^(?:D:)?(\d{4})(\d{2})?(\d{2})?(\d{2})?(\d{2})?(\d{2})?(?:([Z+-])(\d{2})?'?(\d{2})?'?)?$/.exec(String(value));
  if(!m)return new Date(NaN);
  const year=Number(m[1]),month=Number(m[2]||1)-1,day=Number(m[3]||1),hour=Number(m[4]||0),minute=Number(m[5]||0),second=Number(m[6]||0),zh=Number(m[8]||0),zm=Number(m[9]||0);
  if(month<0||month>11||day<1||day>31||hour>23||minute>59||second>59||zh>23||zm>59||(m[7]==='Z'&&(zh||zm)))return new Date(NaN);
  const date=new Date(0);
  if(m[7]){date.setUTCFullYear(year,month,day);date.setUTCHours(hour,minute,second,0);if(date.getUTCFullYear()!==year||date.getUTCMonth()!==month||date.getUTCDate()!==day)return new Date(NaN);return new Date(date.getTime()-(m[7]==='-'?-1:1)*(zh*60+zm)*60000)}
  date.setFullYear(year,month,day);date.setHours(hour,minute,second,0);return date;
}
function __docInfo(data){
  const standard=['Title','Author','Authors','ContactEmail','Subject','Keywords','Creator','Producer','CreationDate','ModDate','Trapped'];
  return new Proxy(data,{get(target,key,receiver){
    if(typeof key!=='string')return Reflect.get(target,key,receiver);
    const normalized=key.toLowerCase();
    for(const candidate of standard)if(candidate.toLowerCase()===normalized){const value=Object.prototype.hasOwnProperty.call(target,candidate)?target[candidate]:'';return value!==''&&(candidate==='CreationDate'||candidate==='ModDate')?__pdfInfoDate(value):Array.isArray(value)?value.slice():value}
    const value=Reflect.has(target,key)?Reflect.get(target,key,receiver):'';
    if(value==='true'||value==='false')return value==='true';
    // Reader accepts plain decimal metadata, but keeps exponents/whitespace text.
    // The final guard also rejects the trailing line terminators accepted by $.
    return typeof value==='string'&&/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)$(?![\s\S])/.test(value)?Number(value):value;
  },set(){return __host.unsupported('Doc.info metadata mutation/persistence')},deleteProperty(){return __host.unsupported('Doc.info metadata mutation/persistence')},defineProperty(){return __host.unsupported('Doc.info metadata mutation/persistence')}});
}
Object.assign(globalThis,{
  toString(){return '[object Doc]'},
  closeDoc(discard=false){if(typeof __closeDocument!=='function')return __host.unsupported('Doc.closeDoc');return __closeDocument(!!discard)},
  bringToFront(){if(typeof __frontDocument!=='function')return __host.unsupported('Doc.bringToFront');return __frontDocument()},
  info:__docInfo(__host.data.info),documentFileName:__host.data.file,path:__host.data.path,
  numPages:__host.data.pages,numFields:__host.names.length,calculate:true,delay:false,dirty:false,pageNum:0,
  getField(n){if(globalThis.__nativeDocumentClosed)throw Error('Document is closed');n=String(n).replace(/\.{2,}/g,'.');if(__host.fields[n])return __host.fields[n];const selected=/^(.*)\.(\d+)$/.exec(n);if(selected&&__host.fields[selected[1]]){const base=__host.fields[selected[1]],index=Number(selected[2]);if(!base._widgets[index])return null;return new Proxy(base,{get(target,key){if(key==='page')return target._widgets[index].page;if(key==='display')return __host.widgetDisplay(target,index);if(key==='rect')return __host.widgetRect(target,index);if(key==='setFocus')return function(){__host.focusField(target.name,index);};const v=target[key];return typeof v==='function'?v.bind(target):v},set(target,key,value){if(key==='display')__host.setWidgetDisplay(target,index,value);else if(key==='rect')__host.setWidgetRect(target,index,value);else target[key]=value;return true}})}const rawChildren=__host.prefixChildren(n),children=rawChildren?rawChildren.slice():null;return children&&children.length?new Proxy({name:n,getArray(){return children.map(x=>__host.fields[x]).filter(Boolean)}},{get(o,k){if(k in o)return o[k];const first=__host.fields[children[0]];if(k==='checkThisBox')return function(i,on){const val=on?(first.exportValues[i]||'Yes'):'Off';for(const child of children.slice())if(__host.fields[child])__host.fields[child].value=val;};if(k==='setItems')return function(items){const next=items.slice();for(const child of children.slice())if(__host.fields[child])__host.fields[child].setItems(next);};if(k==='clearItems')return function(){for(const child of children.slice())if(__host.fields[child])__host.fields[child].clearItems();};if(k==='insertItemAt')return function(label,exp,i){for(const child of children.slice())if(__host.fields[child])__host.fields[child].insertItemAt(label,exp,i);};if(k==='deleteItemAt')return function(i){for(const child of children.slice())if(__host.fields[child])__host.fields[child].deleteItemAt(i);};if(k==='buttonSetCaption')return function(c,face=0){for(const child of children.slice())if(__host.fields[child])__host.fields[child].buttonSetCaption(c,face);};if(k==='buttonSetIcon')return function(icon,face=0){let res;for(const child of children.slice())if(__host.fields[child])res=__host.fields[child].buttonSetIcon(icon,face);return res;};if(k==='buttonImportIcon')return function(cPath,nPage=0){const code=first.buttonImportIcon(cPath,nPage);if(code===0){const icon=first.buttonGetIcon(0);for(let i=1;i<children.length;i++)if(__host.fields[children[i]])__host.fields[children[i]].buttonSetIcon(icon,0);}return code;};if(k==='browseForFileToSubmit')return function(){if(first.type!=='text'||!(first._exportFlags&1048576))throw Error('File selection requires a file-select text field');if(typeof __browsePdf!=='function')return __host.unsupported('Field.browseForFileToSubmit');const path=__browsePdf();if(path!==null)for(const child of children.slice())if(__host.fields[child])__host.fields[child].value=path;};const v=first[k];return typeof v==='function'?v.bind(first):v},set(o,k,v){for(const child of children.slice())if(__host.fields[child])__host.fields[child][k]=v;return true}}):null},
  getDataObject(name){const found=__host.dataObjects().filter(d=>d.name===name);if(!found.length)throw Error('Unknown data object '+name);return found[0]},
  exportDataObject:__host.exportDataObject,
  exportAsXFDFStr(options={}){if(globalThis.__nativeDocumentClosed)throw Error('Document is closed');if(!options||typeof options!=='object'||Array.isArray(options))return __host.unsupported('Doc.exportAsXFDFStr positional options');return __xfdfExport(JSON.stringify({options,href:String(path||documentFileName||''),fields:__host.names.map(name=>{const f=__host.fields[name];return {name,type:f.type,flags:f._exportFlags,value:Array.isArray(f.value)?f.value:f.valueAsString,rich:f.richText?f._richRaw:null,defaultStyle:f._defaultStyle}})}))},
  importAnXFDF(path){if(globalThis.__nativeDocumentClosed)throw Error('Document is closed');if(path&&typeof path==='object')path=path.cPath;return __host.importXFDF(JSON.parse(__xfdfRead(path===undefined?'':String(path))))},
  importDataObject(){return __host.unsupported('Doc.importDataObject')},
  getNthFieldName(i){return __host.names[i]},calculateNow:__host.calculateNow,
  resetForm(list){if(typeof list==='string')list=[list];for(const n of __host.names){if(!list||list.some(x=>n===x||n.startsWith(x+'.')))__host.fields[n].value=__host.fields[n].defaultValue;}},
  getTemplate(n){return __host.data.templates&&__host.data.templates[n]?{name:n,spawn(index,rename,overlay){return __host.spawn(n,index,rename,overlay)}}:null},
  get templates(){return Object.keys(__host.data.templates||{}).map(n=>getTemplate(n))},
  removeField:__host.removeField,deletePages:__host.deletePages,
  getPrintParams(){return {firstPage:0,lastPage:numPages-1,interactive:0,DuplexType:1,constants:{interactionLevel:{full:0,automatic:1,silent:2},duplexTypes:{Simplex:1,DuplexFlipLongEdge:2,DuplexFlipShortEdge:3}}}},
  print(params){if(!params||typeof params!=='object')return __host.unsupported('Doc.print legacy arguments');return __host.print(params)},
});

Object.defineProperty(globalThis,'dataObjects',{get:__host.dataObjects});
Object.defineProperty(globalThis,'pane',{enumerable:true,get(){return __host.pane},set(v){__host.pane=v}});

function AFRange_Validate(lower,minimum,upper,maximum){let n=Number(event.value);if(event.value!==''&&((lower&&n<minimum)||(upper&&n>maximum)))event.rc=false;}
function AFDate_Format(format){if(event.value){let d=util.scand(format,event.value);if(d)event.value=util.printd(format,d);}}

function __bookmark(node,parent){
  function changed(){__host.data.bookmarksChanged=true;globalThis.dirty=true;__host.markDirty();}
  const children=(node.children||[]).map(child=>__bookmark(child,node));node.children=children;
  for(const property of ['name','open','style','color']){let value=node[property];if(value===undefined)value=({name:'',open:false,style:0,color:['RGB',0,0,0]})[property];Object.defineProperty(node,property,{enumerable:true,get(){return value},set(v){if(JSON.stringify(v)!==JSON.stringify(value)){value=v;changed()}}});}
  node.execute=function(){const previous=globalThis.event;globalThis.event={type:'Bookmark',name:'Mouse Up',target:this,rc:true};try{if(this.code)return (0,eval)(this.code);if(this.destinationPage!==undefined){if(this.destinationApproximate)__host.gap('Bookmark destination zoom/position');pageNum=this.destinationPage;}else if(this.unsupportedAction)return __host.unsupported('Bookmark action '+this.unsupportedAction);}finally{globalThis.event=previous}};
  node.setAction=function(code){this.code=String(code);this.actionChanged=true;delete this.destinationPage;changed()};
  node.createChild=function(o,expr,index){if(typeof o==='string')o={cName:o,cExpr:expr,nIndex:index};const at=o.nIndex===undefined?0:Number(o.nIndex);if(!Number.isInteger(at)||at<0||at>this.children.length)throw Error('Invalid bookmark insertion index');this.children.splice(at,0,__bookmark({name:String(o.cName||''),code:o.cExpr===undefined?'':String(o.cExpr),actionChanged:true,children:[]},this));changed()};
  node.remove=function(){if(!parent)throw Error('Cannot remove bookmark root');const index=parent.children.indexOf(this);if(index>=0){parent.children.splice(index,1);changed()}};
  return node;
}
var bookmarkRoot=__bookmark(__host.data.bookmarks);
delete __host.data.fields;delete __host.data.info;delete __host.data.bookmarks;
function AFNumber_Format(decimals,sepStyle,negStyle,currStyle,currency,prepend){
  if(event.value===''||event.value===null){event.value='';return}
  let numeric=typeof event.value==='number'?event.value:Number(String(event.value).replace(/,/g,''));
  if(!Number.isFinite(numeric))throw Error('AFNumber_Format requires a finite number');
  const negative=numeric<0;let text=Math.abs(numeric).toFixed(Math.max(0,Math.min(20,Math.trunc(decimals))));
  let parts=text.split('.');if(sepStyle===0||sepStyle===2)parts[0]=parts[0].replace(/\B(?=(\d{3})+(?!\d))/g,sepStyle===0?',':'.');
  text=parts.join(sepStyle===2||sepStyle===3?',':'.');
  if(currency)text=prepend?currency+text:text+currency;
  if(negative)text=negStyle===2||negStyle===3?'('+text+')':negStyle===1?text:'-'+text;
  if(negStyle===1||negStyle===3)event.target.textColor=negative?color.red:color.black;
  event.value=text;
}
