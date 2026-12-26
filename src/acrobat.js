// Acrobat host implementation. Original document scripts are loaded unmodified.
// The closure owns all live field state. PDF objects and UI use read-only snapshots.
// Acrobat's legacy replace callbacks receive empty strings for unmatched groups.
// Installed natively via Rust C-function dispatcher when available; JS fallback
// stays for standalone unit-test harnesses.
if(typeof globalThis.__fastReplaceInstalled==='undefined'){
  const __nativeReplace=String.prototype.replace;
  String.prototype.replace=function(pattern,replacement){
    if(typeof replacement!=='function')return __nativeReplace.call(this,pattern,replacement);
    return __nativeReplace.call(this,pattern,function(...args){
      const end=args.length-(typeof args[args.length-1]==='object'?3:2);
      for(let i=1;i<end;i++)if(args[i]===undefined)args[i]='';
      return replacement.apply(undefined,args);
    });
  };
}
// Engine-level fast path for dynamic `Function("return (<json>)")` literals
// (mirrors SpiderMonkey/V8 pure-JSON Function fast paths). Preserves exact
// ECMAScript semantics: falls back to native Function on any non-JSON syntax,
// `__proto__` key, or multi-argument invocation, and always returns a fresh
// mutable deep-cloned object graph on every invocation.
(function(){
  const NativeFunction=globalThis.Function;
  const tryParseJsonReturn=typeof globalThis.__tryParseJsonReturn==='function'?globalThis.__tryParseJsonReturn:null;
  const clonePureJson=typeof globalThis.__clonePureJson==='function'?globalThis.__clonePureJson:null;
  function FastFunction(){
    if(arguments.length===1&&typeof arguments[0]==='string'){
      const body=arguments[0];
      if(tryParseJsonReturn&&clonePureJson){
        if(body.length>=9&&body.startsWith('return ')){
          let parsed=tryParseJsonReturn(body);
          if(parsed!==undefined){
            let used=false;
            return function anonymous(){
              if(!used){used=true;const v=parsed;parsed=null;return v;}
              const fresh=tryParseJsonReturn(body);
              return fresh!==undefined?fresh:NativeFunction.call(undefined,body)();
            };
          }
        }
      }else if(body.length>=9&&body.startsWith('return ')){
        let expr=body.slice(7).trim();
        if(expr.length>=2&&expr.charCodeAt(0)===40&&expr.charCodeAt(expr.length-1)===41){
          expr=expr.slice(1,-1).trim();
        }
        const first=expr.charCodeAt(0);
        if(expr.length>=2&&(first===123||first===91)&&expr.indexOf('__proto__')<0){
          try{
            let cached=JSON.parse(expr);
            let used=false;
            return function anonymous(){
              if(!used){used=true;const v=cached;cached=undefined;return v;}
              return JSON.parse(expr);
            };
          }catch(_){}
        }
      }
    }
    return NativeFunction.apply(this,arguments);
  }
  Object.setPrototypeOf(FastFunction,NativeFunction);
  FastFunction.prototype=NativeFunction.prototype;
  Object.defineProperty(NativeFunction.prototype,'constructor',{value:FastFunction,writable:true,configurable:true});
  globalThis.Function=FastFunction;
})();
var __host = (function () {
  const loadTemplate=typeof globalThis.__templateData==='function'?globalThis.__templateData:null;
  const loadIconKey=typeof globalThis.__iconKey==='function'?globalThis.__iconKey:null;
  const loadFieldData=typeof globalThis.__fieldData==='function'?globalThis.__fieldData:null;
  const nativeToSource=typeof globalThis.__toSource==='function'?globalThis.__toSource:null;
  const data=JSON.parse(__initial), fields=Object.create(null), names=[], nameSet=new Set(), journal=[];
  const actionStrings=Array.isArray(data.actionStrings)?data.actionStrings:null;
  const timers=new Map(), menus={}, gaps=[], errors=[], printJobs=[], attachmentExports=[], xfdfImports=[], launchedUrls=[];
  const assigning=new Set(), formatDirty=new Set(), formatting=new Set();
  const dirtyFields=new Set(), removedFields=new Set();
  const actionFnCache=new Map();
  const NOOP_FN=function(){};
  const UNSAFE_FN_RE=/\b(?:function|let|const|eval|arguments|return|import|export|with)\b/;
  const NUM_RE=/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?$/i;
  const NON_ASCII_RE=/[\u007f-\uffff]/;
  const NON_ASCII_GLOBAL_RE=/[\u007f-\uffff]/g;
  const PDF_NORM_RE=/[\u00a0\ufb01\ufb02]/;
  const CRLF_RE=/\r\n|\r|\n/g;
  const FIELD_EVENT_NAMES={C:'Calculate',V:'Validate',K:'Keystroke',F:'Format',U:'Mouse Up',D:'Mouse Down',Fo:'Focus',Bl:'Blur'};
  const ACTION_KEYS={Calculate:'C',Validate:'V',Keystroke:'K',Format:'F',MouseUp:'U',MouseDown:'D',OnFocus:'Fo',OnBlur:'Bl'};
  const ALIGN_NAMES=['left','center','right'];
  let clock=0, lastDesktopTick=0, timerId=0, calculating=false, pending=false, revision=0, structureRevision=0, bookmarksRevision=0, consoleRevision=0, importBatch=0, importActive=0, paneState='', startupLoad=true, gcNeeded=false, lastEditCalculated=false, orderDirty=false;
  let prefixMap=null, prefixProxyCache=null, orderSet=null, formatNames=null, pageFieldNames=null;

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
  function markValueDirty(f){if(!f._dirty){f._dirty=true;dirtyFields.add(f.name);}}
  function markFieldDirty(f){f._metaDirty=true;if(!f._dirty){f._dirty=true;dirtyFields.add(f.name);}}
  function invalidatePrefixCache(){prefixMap=null;prefixProxyCache=null;}
  function invalidateOrderCache(){orderSet=null;}
  function invalidateFormatCache(){formatNames=null;}
  function ensureOrderSet(){
    if(orderSet===null){
      orderSet=new Set();
      const ord=data.order;
      for(let i=0;i<ord.length;i++){const e=ord[i];if(typeof e==='string')orderSet.add(e);}
    }
    return orderSet;
  }
  function ensureField(n){
    if(typeof n!=='string')return undefined;
    let f=fields[n];
    if(f)return f;
    if(!loadFieldData||!nameSet.has(n))return undefined;
    const raw=loadFieldData(n);
    if(!raw)return undefined;
    f=new Field(n,typeof raw==='string'?JSON.parse(raw):raw);
    fields[n]=f;
    return f;
  }
  function materializeAllFields(){
    if(!loadFieldData)return;
    for(let i=0;i<names.length;i++){
      const n=names[i];
      if(!fields[n])ensureField(n);
    }
  }
  function ensureFormatNames(){
    if(formatNames===null){
      formatNames=[];
      for(let i=0;i<names.length;i++){const n=names[i],f=ensureField(n);if(f&&f._actions.F)formatNames.push(n);}
    }
    return formatNames;
  }
  function updateFormatName(n,hasFormat){
    if(formatNames===null)return;
    const idx=formatNames.indexOf(n);
    if(hasFormat&&idx<0)formatNames.push(n);
    else if(!hasFormat&&idx>=0)formatNames.splice(idx,1);
  }
  function ensurePrefixMap(){
    if(prefixMap!==null)return prefixMap;
    prefixMap=new Map();
    prefixProxyCache=new Map();
    for(let i=0;i<names.length;i++){
      const name=names[i];
      let dot=name.indexOf('.');
      while(dot>=0){
        const prefix=name.slice(0,dot);
        let list=prefixMap.get(prefix);
        if(!list){list=[name];prefixMap.set(prefix,list);}
        else list.push(name);
        dot=name.indexOf('.',dot+1);
      }
    }
    return prefixMap;
  }

  // Serialized state is stored in PDF text fields, which normalize literal
  // NBSP and line separators. Quote UTF-16 units so evaluating saved state
  // restores string values and property names without transport damage.
  function sourceString(value){
    const q=JSON.stringify(value);
    if(!NON_ASCII_RE.test(q))return q;
    return q.replace(NON_ASCII_GLOBAL_RE,ch=>'\\u'+ch.charCodeAt(0).toString(16).padStart(4,'0'));
  }
  function recordSourceError(v){errors.push({stage:'original-caught-exception',error:String(v),stack:v.stack});}
  function sourceJs(v, seen) {
    if(v===undefined)return 'undefined';
    if(v===null)return 'null';
    const t=typeof v;
    if(t==='string')return sourceString(v);
    if(t==='number')return Number.isFinite(v)?String(v):'null';
    if(t==='boolean')return v?'true':'false';
    if(t==='function')return v.toString();
    if(v instanceof RegExp)return v.toString();
    if(v instanceof Date)return '(new Date('+v.getTime()+'))';
    if(v instanceof Error){recordSourceError(v);return '(new '+v.name+'('+sourceString(v.message)+'))'}
    if(t!=='object')return JSON.stringify(v);
    if(!seen)seen=new Set();
    if(seen.has(v))throw Error('cyclic toSource');
    seen.add(v);
    let s;
    if(Array.isArray(v)){
      const parts=new Array(v.length);
      for(let i=0;i<v.length;i++)parts[i]=sourceJs(v[i],seen);
      s='['+parts.join(',')+']';
    }else{
      const keys=Object.keys(v);
      const parts=new Array(keys.length);
      for(let i=0;i<keys.length;i++){const k=keys[i];parts[i]=sourceString(k)+':'+sourceJs(v[k],seen);}
      s='({'+parts.join(',')+'})';
    }
    seen.delete(v);
    return s;
  }
  function source(v, seen) {
    if(nativeToSource&&!seen)return nativeToSource(v,recordSourceError);
    return sourceJs(v,seen);
  }
  Object.defineProperty(Object.prototype,'toSource',{value:function(){return source(this)},configurable:true});

  function cloneVal(v){
    if(v===null||typeof v!=='object')return v;
    if(Array.isArray(v)){const len=v.length,out=new Array(len);for(let i=0;i<len;i++)out[i]=cloneVal(v[i]);return out;}
    const out={};for(const k in v)if(Object.prototype.hasOwnProperty.call(v,k))out[k]=cloneVal(v[k]);return out;
  }
  function copyData(v){return v===undefined?undefined:cloneVal(v);}
  function cloneColor(c){return Array.isArray(c)?c.slice():cloneVal(c);}
  function sameColor(a,b){
    if(a===b)return true;
    if(!Array.isArray(a)||!Array.isArray(b)||a.length!==b.length)return false;
    for(let i=0;i<a.length;i++)if(a[i]!==b[i])return false;
    return true;
  }
  function sameRect(a,b){
    if(a===b)return true;
    if(!Array.isArray(a)||!Array.isArray(b)||a.length!==b.length)return false;
    for(let i=0;i<a.length;i++)if(a[i]!==b[i])return false;
    return true;
  }
  function sameItems(a,b){
    if(a===b)return true;
    if(!Array.isArray(a)||!Array.isArray(b)||a.length!==b.length)return false;
    for(let i=0;i<a.length;i++){
      const ai=a[i],bi=b[i];
      if(ai===bi)continue;
      if(Array.isArray(ai)&&Array.isArray(bi)&&ai.length===bi.length){
        for(let j=0;j<ai.length;j++)if(ai[j]!==bi[j])return false;
      }else return false;
    }
    return true;
  }
  function deepEqual(a,b){
    if(a===b)return true;
    if(a===null||b===null||typeof a!=='object'||typeof b!=='object')return false;
    if(Array.isArray(a)){
      if(!Array.isArray(b)||a.length!==b.length)return false;
      for(let i=0;i<a.length;i++)if(!deepEqual(a[i],b[i]))return false;
      return true;
    }
    if(Array.isArray(b))return false;
    const ka=Object.keys(a),kb=Object.keys(b);
    if(ka.length!==kb.length)return false;
    for(let i=0;i<ka.length;i++){const k=ka[i];if(!Object.prototype.hasOwnProperty.call(b,k)||!deepEqual(a[k],b[k]))return false;}
    return true;
  }
  function sameSpan(a,b,skipText){
    if(a===b)return true;
    if(!a||!b)return false;
    let kaCount=0,kbCount=0;
    for(const k in a)if(Object.prototype.hasOwnProperty.call(a,k)&&!(skipText&&k==='text'))kaCount++;
    for(const k in b)if(Object.prototype.hasOwnProperty.call(b,k)&&!(skipText&&k==='text'))kbCount++;
    if(kaCount!==kbCount)return false;
    for(const k in a){
      if(!Object.prototype.hasOwnProperty.call(a,k)||(skipText&&k==='text'))continue;
      if(!Object.prototype.hasOwnProperty.call(b,k))return false;
      const va=a[k],vb=b[k];
      if(k==='text'){
        const sa=String(va),sb=String(vb);
        if(sa!==sb&&sa.replace(CRLF_RE,'\r')!==sb.replace(CRLF_RE,'\r'))return false;
      }else if(!deepEqual(va,vb))return false;
    }
    return true;
  }
  function sameRich(a,b){
    if(a===b)return true;
    const al=a?a.length:0,bl=b?b.length:0;
    if(!al&&!bl)return true;
    if(al!==bl)return false;
    for(let i=0;i<al;i++)if(!sameSpan(a[i],b[i],false))return false;
    return true;
  }
  function computeNumVal(kind,raw){
    if(kind!=='Btn'&&typeof raw==='string'&&raw.length>0){
      const c=raw.charCodeAt(0);
      if((c>=48&&c<=57)||c===43||c===45||c===46){
        if(NUM_RE.test(raw))return Number(raw);
      }
    }
    return raw;
  }
  function displayFlags(value,old){value=Number(value);if(value!==0&&value!==1&&value!==2&&value!==3)throw Error('Invalid field display');return (old&~(2|4|32))|(value===0?4:value===1?6:value===2?0:36);}
  function widgetDisplay(f,index){const w=f._widgets[index];if(!w||w.flags===undefined)return f._fallbackDisplay;const flags=w.flags;return flags&2?1:flags&32?3:flags&4?0:2;}
  function setWidgetDisplay(f,index,value){const w=f._widgets[index];if(!w)throw Error('Invalid widget index');const next=displayFlags(value,w.flags===undefined?displayFlags(f._fallbackDisplay,4):w.flags);if(next!==w.flags){w.flags=next;markFieldDirty(f);revision++;}}
  function widgetRect(f,index){const w=f._widgets[index],r=w&&w.rect;if(!w||w.page<0||!r||r.length!==4)return invalidFieldGet();const fixed=v=>Math.round(v*65536)/65536;return [fixed(r[0]),fixed(Math.max(r[1],r[3])),fixed(r[2]),fixed(Math.min(r[1],r[3]))];}
  function setWidgetRect(f,index,r){if(!Array.isArray(r)||r.length!==4||r.some(v=>!Number.isFinite(Number(v))))throw Error('Invalid field rectangle');const w=f._widgets[index];if(!w)throw Error('Invalid widget index');if(w.page<0){const e=new Error('Set not possible, invalid or unknown.');e.name='InvalidSetError';throw e;}const next=[Number(r[0]),Math.min(Number(r[1]),Number(r[3])),Number(r[2]),Math.max(Number(r[1]),Number(r[3]))];if(!sameRect(w.rect,next)){w.rect=next;markFieldDirty(f);revision++;}}
  function invalidFieldGet(){const e=new Error('Get not possible, invalid or unknown.');e.name='InvalidGetError';throw e;}
  function richStyleColor(value){if(!Array.isArray(value))throw Error('Invalid text color');let rgb;if(value[0]==='RGB'&&value.length===4)rgb=value.slice(1);else if(value[0]==='G'&&value.length===2)rgb=[value[1],value[1],value[1]];else return unsupported('Field.defaultStyle color '+value[0]);if(rgb.some(v=>!Number.isFinite(Number(v))))throw Error('Invalid text color');return ['RGB',Math.round(Math.round(Math.max(0,Math.min(1,Number(rgb[0])))*255)/255*65536)/65536,Math.round(Math.round(Math.max(0,Math.min(1,Number(rgb[1])))*255)/255*65536)/65536,Math.round(Math.round(Math.max(0,Math.min(1,Number(rgb[2])))*255)/255*65536)/65536];}
  function textValue(f,value){let text=String(value);if(PDF_NORM_RE.test(text))text=__normalizePdfText(text);if(text.indexOf('\r')>=0||text.indexOf('\n')>=0)return text.replace(CRLF_RE,f._multiline?'\r':' ');return text;}
  function richChanges(value){return (String(value).match(/[^\r]*\r|[^\r]+$/g)||[]).map(text=>({changeMarker:true,text}));}
  function richImportText(spans){return spans.map(span=>String(span.text||'')+(span.endParagraph&&!/[\r\n]$/.test(span.text)?'\r':'')).join('');}
  function richText(spans){let out='';if(spans)for(let i=0;i<spans.length;i++){const t=spans[i].text;if(t!==undefined)out+=String(t);}return out;}
  function richDecorations(span){
    // Reader accepts literal booleans and its named underline modes, rather
    // than generic truthiness. Explicit none retains an empty-string property.
    if(span.underline===true)span.underline='underline';
    else if(span.underline==='none'){span.underline='';span.strikethrough=span.strikethrough===true;}
    else if(span.underline!=='underline'&&span.underline!=='double'&&span.underline!=='word')delete span.underline;
    if(span.strikethrough!==true&&span.underline!=='')delete span.strikethrough;
    return span;
  }
  function ensureInitialStyle(f){
    if(f._initialStyle===null){
      f._initialStyle={
        alignment:ALIGN_NAMES[f._initialAlignment]||f._alignment,
        fontFamily:f._richMetaNull?[f._initialTextFont]:[f._initialTextFont,'sans-serif'],
        fontStretch:'normal',
        fontStyle:'normal',
        fontWeight:400,
        textColor:['RGB',0,0,0],
        textSize:f._initialTextSize
      };
    }
    return f._initialStyle;
  }
  function ensureDefaultStyle(f){
    if(f._defaultStyle===null){
      f._defaultStyle=cloneVal(ensureInitialStyle(f));
    }
    return f._defaultStyle;
  }
  function fontInfoFor(f,font){
    const initStyle=ensureInitialStyle(f);
    if(font===f._initialTextFont)return {family:initStyle.fontFamily[0],weight:initStyle.fontWeight,style:initStyle.fontStyle};
    const suffix=/(?:-)?(BoldItalic|BoldOblique|Bold|Italic|Oblique)$/.exec(font);
    let family=suffix?font.slice(0,suffix.index):font;
    family=({'SegoeUI':'Segoe UI','Times-Roman':'Times'})[family]||family;
    return {family,weight:suffix&&/Bold/.test(suffix[1])?700:400,style:suffix&&/Italic|Oblique/.test(suffix[1])?'italic':'normal'};
  }
  function fontNameFor(f,style){
    const initStyle=ensureInitialStyle(f);
    const family=style.fontFamily[0],bold=Number(style.fontWeight)>=600,italic=/italic|oblique/i.test(style.fontStyle);
    if(family===initStyle.fontFamily[0]&&Number(style.fontWeight)===Number(initStyle.fontWeight)&&style.fontStyle===initStyle.fontStyle)return f._initialTextFont;
    if(family==='Helvetica'||family==='Courier')return family+(bold||italic?'-'+(bold?'Bold':'')+(italic?'Oblique':''):'');
    if(family==='Times')return 'Times-'+(bold?(italic?'BoldItalic':'Bold'):(italic?'Italic':'Roman'));
    const base=family==='Segoe UI'?'SegoeUI':family;
    if(bold||italic)gap('Field.defaultStyle nonstandard font face mapping');
    return base+(bold||italic?'-'+(bold?'Bold':'')+(italic?'Italic':''):'');
  }
  function normalizeRich(f,input){
    if(!Array.isArray(input))return [];
    const defStyle=ensureDefaultStyle(f);
    const result=[];
    for(let i=0;i<input.length;i++){
      const item=input[i];if(!item||typeof item!=='object'||Array.isArray(item))throw Error('Invalid rich span');
      const span=Object.assign(cloneVal(defStyle),richDecorations(cloneVal(item)));delete span.changeMarker;
      if(typeof span.textSize==='number'&&Number.isFinite(span.textSize)&&!Number.isInteger(span.textSize))span.textSize=__roundRichMetric(span.textSize);
      if(typeof span.linespacing==='number'&&Number.isFinite(span.linespacing)&&!Number.isInteger(span.linespacing))span.linespacing=__roundRichMetric(span.linespacing);
      span.text=textValue(f,item.text===undefined?'':item.text);
      if(!span.endParagraph||i===input.length-1)delete span.endParagraph;
      if(item.textColor){
        let rgb;
        if(item.textColor[0]==='RGB')rgb=item.textColor;
        else if(item.textColor[0]==='G')rgb=['RGB',item.textColor[1],item.textColor[1],item.textColor[1]];
        else return unsupported('Field.richValue color '+item.textColor[0]);
        span.textColor=[
          'RGB',
          Math.round(Math.floor(Math.floor(Math.max(0,Math.min(1,Number(rgb[1])))*65536)/65536*255)/255*65536)/65536,
          Math.round(Math.floor(Math.floor(Math.max(0,Math.min(1,Number(rgb[2])))*65536)/65536*255)/255*65536)/65536,
          Math.round(Math.floor(Math.floor(Math.max(0,Math.min(1,Number(rgb[3])))*65536)/65536*255)/255*65536)/65536
        ];
      }
      if(span.text||span.endParagraph){
        const previous=result[result.length-1];
        if(previous&&!previous.endParagraph&&!span.endParagraph&&sameSpan(previous,span,true))previous.text+=span.text;
        else result.push(span);
      }
    }
    return result;
  }
  function formatResult(f,e){
    const rich=f._richText?(e._valueWritten?null:e._richWritten?normalizeRich(f,e._richData):cloneVal(e._richData)):undefined;
    const eValStr=String(e.value);
    const signature=rich===undefined?eValStr:JSON.stringify([eValStr,rich]);
    // Retain the last display signature across value commits, which invalidate
    // the Format cache even when the canonical value itself is unchanged.
    if((f._formatSignature!==undefined&&f._formatSignature!==signature)||(rich==null&&eValStr!==f.valueAsString)){
      f._appearanceDirty=true;
      markValueDirty(f);
    }
    if(f._formatted!==e.value||(rich!==f._formattedRichValue&&!sameRich(f._formattedRichValue,rich))){
      revision++;
      markValueDirty(f);
    }
    f._formatSignature=signature;f._formatted=e.value;f._formattedRichValue=rich;
  }
  function reformat(f,duringCalculation=false){if(!f._actions.F||(calculating&&!duringCalculation)||formatting.has(f.name))return;formatting.add(f.name);formatDirty.delete(f.name);try{formatResult(f,eventRun(f,'F',f.value));}finally{formatting.delete(f.name);}}

  function resolveActions(rawActions){
    const out={};
    if(!rawActions)return out;
    for(const k in rawActions){
      if(!Object.prototype.hasOwnProperty.call(rawActions,k))continue;
      const v=rawActions[k];
      out[k]=typeof v==='number'&&actionStrings?actionStrings[v]:v;
    }
    return out;
  }

  function Field(n,x){
    const xKind=x.kind,xFlags=x.flags||0,xTextFont=x.text_font||'Helvetica',xAlignment=x.alignment||0,xTextSize=x.text_size||0,xDisplay=x.display||0;
    const raw=x.value===undefined?'':x.value;
    this.name=n;
    this._kind=xKind;
    this._exportFlags=xFlags;
    this._raw=raw;
    this._numVal=computeNumVal(xKind,raw);
    this.defaultValue=x.default_value===undefined?'':x.default_value;
    this._userName=x.user_name||'';
    this._submitName=x.submit_name||'';
    this.type=xKind==='Tx'?'text':xKind==='Ch'?(xFlags&131072?'combobox':'listbox'):xKind==='Btn'?(xFlags&65536?'button':xFlags&32768?'radiobutton':'checkbox'):undefined;
    this._readonly=!!(xFlags&1);
    this._fallbackDisplay=xDisplay;
    this._textSize=xTextSize;
    this._initialTextSize=xTextSize;
    this._textFont=xTextFont;
    this._initialTextFont=xTextFont;
    this._multiline=!!(xFlags&4096);
    this.password=!!(xFlags&8192);
    this._richText=xKind==='Tx'&&!!(xFlags&33554432);
    this._textColor=x.text_color||['G',0];
    this._fillColor=x.fill_color||['T'];
    this._strokeColor=x.stroke_color||['T'];
    this._alignment=ALIGN_NAMES[xAlignment]||'left';
    this._initialAlignment=xAlignment;
    this._lineWidth=x.line_width===undefined?1:x.line_width;
    this._borderStyle=x.border_style||'solid';
    this.buttonPosition=0;
    this.buttonAlignX=50;
    this.buttonAlignY=50;
    this.items=x.items||[];
    this.exportValues=x.export_values||['Yes'];
    const defaultWidgetFlags=displayFlags(xDisplay,4);
    const rawWidgets=x.widgets||[];
    for(let i=0;i<rawWidgets.length;i++){
      const w=rawWidgets[i];
      if(w.flags===undefined)w.flags=defaultWidgetFlags;
      if(w.actions&&actionStrings){
        for(const ak in w.actions){
          const av=w.actions[ak];
          if(typeof av==='number')w.actions[ak]=actionStrings[av];
        }
      }
    }
    this._widgets=rawWidgets;
    this._actions=resolveActions(x.actions);
    this._captionInitial=x.caption||'';
    this._caption=undefined;
    this._captions=undefined;
    this._iconKey=x.icon_key;
    this._icon=undefined;
    this._modifiedActions=undefined;
    this._formatted=undefined;
    this._formattedRichValue=undefined;
    this._formatSignature=undefined;
    this._appearanceDirty=false;
    this._lastRejected=false;
    this._dirty=false;
    this._metaDirty=false;
    this._richDirty=false;
    this._styleBatch=false;
    this._richInput=undefined;
    this._settingRich=false;
    this._importInput=undefined;
    this._richMetaNull=x.rich_metadata===null;
    if(x.rich_metadata&&x.rich_metadata.defaultStyle){
      this._initialStyle=cloneVal(x.rich_metadata.defaultStyle);
      this._defaultStyle=cloneVal(x.rich_metadata.defaultStyle);
    }else{
      this._initialStyle=null;
      this._defaultStyle=null;
    }
    const initSpans=x.rich_value||(x.rich_metadata&&x.rich_metadata.spans);
    if(initSpans&&initSpans.length){
      this._richRaw=cloneVal(initSpans);
      this._initialRichRaw=cloneVal(initSpans);
    }else if(this._richText&&String(raw)){
      this._richRaw=normalizeRich(this,[{text:String(raw)}]);
      this._initialRichRaw=cloneVal(this._richRaw);
    }else{
      this._richRaw=[];
      this._initialRichRaw=this._richRaw;
    }
  }

  Object.defineProperties(Field.prototype,{
    value:{
      enumerable:true,
      get(){return this._numVal;},
      set(v){
        const f=this,xKind=f._kind,xFlags=f._exportFlags,n=f.name;
        if(v===undefined||v===null||(typeof v==='object'&&!(xKind==='Ch'&&xFlags&2097152&&Array.isArray(v))))v=String(v);
        if(xKind==='Btn'&&!(xFlags&65536)&&v==='')v='Off';
        if(typeof v==='string'&&xKind==='Tx')v=textValue(f,v);
        if(!f._richText&&!f._importInput&&String(f._raw)===String(v)){reformat(f,calculating&&globalThis.event&&event.name==='Calculate'&&event.target!==f);return;}
        if(data.trace&&data.trace.includes(n))__log(n+': '+String(f._raw)+' -> '+String(v)+'\n'+new Error().stack);
        const nested=assigning.has(n),crossCalculation=calculating&&globalThis.event&&event.type==='Field'&&event.target!==f;
        if(nested&&!crossCalculation){
          const nextRich=f._richText?normalizeRich(f,[{text:String(v)}]):null;
          const changed=f._raw!==v||!!(nextRich&&!sameRich(nextRich,f._richRaw));
          if(changed){
            formatDirty.add(n);revision++;markValueDirty(f);
            f._raw=v;f._numVal=computeNumVal(xKind,v);
            if(nextRich){f._richRaw=nextRich;f._richDirty=true;f._metaDirty=true;}
            f._formatted=undefined;f._formattedRichValue=undefined;
          }
          return;
        }
        assigning.add(n);
        let rejected=false;
        try {
          const original=v,text=String(v),input=f._settingRich?cloneVal(f._richInput):null;
          const k=eventRun(f,'K',text,undefined,f._richText?(f._importInput?(f._importInput.spans!==null?cloneVal(f._importInput.spans):(text?richChanges(text):null)):(f._settingRich?cloneVal(f._richRaw):(text?richChanges(text):null))):null);
          if(!k.rc){rejected=true;reformat(f);return;}
          const e=eventRun(f,'V',k.value,undefined,k._richData);
          if(e.rc){
            let committed=(f.type==='text'&&!f._richText&&f._actions.V&&!e._valueWritten)||String(e.value)===text?original:e.value;
            let spans;
            if(f._richText){
              if(e._valueWritten||k._valueWritten){spans=normalizeRich(f,[{text:String(e.value)}]);}
              else if(e._richWritten){spans=normalizeRich(f,e._richData);committed=textValue(f,richText(spans));}
              else if(f._importInput&&f._importInput.spans!==null){spans=cloneVal(f._importInput.spans);committed=textValue(f,richImportText(spans));}
              else {spans=normalizeRich(f,f._settingRich?input:[{text:String(e.value)}]);if(f._settingRich)committed=textValue(f,richText(spans));}
            }
            if(String(f._raw)!==String(committed))formatDirty.add(n);
            const spansChanged=!!(spans&&!sameRich(spans,f._richRaw));
            if(f._raw!==committed||spansChanged){revision++;if(spansChanged)markFieldDirty(f);else markValueDirty(f);}
            if(spansChanged){f._richDirty=true;gap('Field.richValue appearance/persistence');}
            f._raw=committed;f._numVal=computeNumVal(xKind,committed);
            if(spans)f._richRaw=spans;
            f._formatted=undefined;f._formattedRichValue=undefined;
            if(globalThis.event&&event.target===f&&event.name==='Calculate')event.value=committed;
            if(globalThis.calculate&&globalThis.app&&app.calculate&&!calculating&&!importBatch){calculateNow();lastEditCalculated=true;}
            reformat(f,crossCalculation);
          }else {rejected=true;if(formatDirty.has(n))reformat(f,crossCalculation);}
        } finally{if(!nested){f._lastRejected=rejected;assigning.delete(n);}}
      }
    },
    valueAsString:{get(){return String(this._raw);}},
    numItems:{get(){return this.items.length;}},
    defaultStyle:{
      enumerable:true,
      get(){if(this._kind!=='Tx'||!this._richText)return invalidFieldGet();return cloneVal(ensureDefaultStyle(this));},
      set(v){
        const f=this;
        if(f._kind!=='Tx'||!f._richText)return unsupported('Field.defaultStyle assignment on plain field');
        if(!v||typeof v!=='object'||Array.isArray(v))throw Error('Invalid default style');
        const next=Object.assign({alignment:'left',fontFamily:['Helvetica'],fontStretch:'normal',fontStyle:'normal',fontWeight:400,textColor:['RGB',0,0,0],textSize:12},cloneVal(v));
        if(!Array.isArray(next.fontFamily)||!next.fontFamily.length||!Number.isFinite(Number(next.textSize))||Number(next.textSize)<0||!['left','center','right'].includes(next.alignment))throw Error('Invalid default style');
        next.textColor=richStyleColor(next.textColor);
        for(const key of ['underline','strikethrough']){if(next[key]===true||typeof next[key]==='number'&&next[key]!==0||next[key]==='true'||next[key]==='1')next[key]=key==='underline'?'underline':true;else delete next[key];}
        const prevStyle=cloneVal(ensureDefaultStyle(f));
        const font=fontNameFor(f,next);
        f._styleBatch=true;
        try{
          f.textSize=Object.prototype.hasOwnProperty.call(v,'textSize')?Number(next.textSize):0;
          f.textFont=font;
          f.textColor=Object.prototype.hasOwnProperty.call(v,'textColor')?next.textColor:['G',0];
          f.alignment=next.alignment;
          if(!deepEqual(prevStyle,next)){revision++;markFieldDirty(f);}
          f._defaultStyle=next;
        }finally{f._styleBatch=false;}
        reformat(f);
      }
    },
    textSize:{
      enumerable:true,
      get(){return this._textSize;},
      set(v){
        const next=Number(v);if(!Number.isFinite(next)||next<0)throw Error('Invalid text size');
        if(next!==this._textSize){revision++;markFieldDirty(this);}
        this._textSize=next;
        if(this._defaultStyle)this._defaultStyle.textSize=next;
        if(!this._styleBatch)reformat(this);
      }
    },
    textFont:{
      enumerable:true,
      get(){return this._textFont;},
      set(v){
        const next=String(v);
        if(next!==this._textFont){revision++;markFieldDirty(this);}
        this._textFont=next;
        const info=fontInfoFor(this,next);
        const ds=ensureDefaultStyle(this);
        ds.fontFamily=[info.family,...ds.fontFamily.slice(1)];ds.fontWeight=info.weight;ds.fontStyle=info.style;
        if(!this._styleBatch)reformat(this);
      }
    },
    richText:{
      enumerable:true,
      get(){return this._richText;},
      set(v){
        const next=!!v;
        if(next!==this._richText){revision++;markFieldDirty(this);}
        this._richText=next;
        if(next)this.value=this.valueAsString;else reformat(this);
      }
    },
    textColor:{
      enumerable:true,
      get(){return cloneColor(this._textColor);},
      set(v){
        const next=cloneColor(v);
        const rc=richStyleColor(next);
        if(!sameColor(next,this._textColor)){revision++;markFieldDirty(this);}
        this._textColor=next;
        if(this._defaultStyle)this._defaultStyle.textColor=rc;
        if(!this._styleBatch)reformat(this);
      }
    },
    fillColor:{
      enumerable:true,
      get(){return cloneColor(this._fillColor);},
      set(v){const next=cloneColor(v);if(!sameColor(next,this._fillColor)){revision++;markFieldDirty(this);}this._fillColor=next;}
    },
    strokeColor:{
      enumerable:true,
      get(){return cloneColor(this._strokeColor);},
      set(v){const next=cloneColor(v);if(!sameColor(next,this._strokeColor)){revision++;markFieldDirty(this);}this._strokeColor=next;}
    },
    alignment:{
      enumerable:true,
      get(){return this._alignment;},
      set(v){
        const next=String(v);if(next!=='left'&&next!=='center'&&next!=='right')throw Error('Invalid alignment');
        if(next!==this._alignment){revision++;markFieldDirty(this);}
        this._alignment=next;
        if(this._defaultStyle)this._defaultStyle.alignment=next;
        if(!this._styleBatch)reformat(this);
      }
    },
    lineWidth:{
      enumerable:true,
      get(){return this._lineWidth;},
      set(v){const next=Number(v);if(!Number.isFinite(next)||next<0)throw Error('Invalid line width');if(next!==this._lineWidth){revision++;markFieldDirty(this);}this._lineWidth=next;}
    },
    borderStyle:{
      enumerable:true,
      get(){return this._borderStyle;},
      set(v){const next=String(v);if(next!==this._borderStyle){revision++;markFieldDirty(this);}this._borderStyle=next;}
    },
    userName:{
      enumerable:true,
      get(){return this._userName;},
      set(v){const next=String(v);if(next!==this._userName){revision++;markFieldDirty(this);}this._userName=next;}
    },
    submitName:{
      enumerable:true,
      get(){return this._submitName;},
      set(v){const next=String(v);if(next!==this._submitName){revision++;markFieldDirty(this);}this._submitName=next;}
    },
    display:{
      enumerable:true,
      get(){return widgetDisplay(this,0);},
      set(v){
        displayFlags(v,4);
        const next=Number(v);
        if(!this._widgets.length&&this._fallbackDisplay!==next){revision++;markFieldDirty(this);}
        this._fallbackDisplay=next;
        for(let i=0;i<this._widgets.length;i++)setWidgetDisplay(this,i,v);
      }
    },
    readonly:{
      enumerable:true,
      get(){return this._readonly;},
      set(v){const next=!!v;if(next!==this._readonly){revision++;markFieldDirty(this);}this._readonly=next;}
    },
    multiline:{
      enumerable:true,
      get(){return this._multiline;},
      set(v){const next=!!v;if(next!==this._multiline){revision++;markFieldDirty(this);}this._multiline=next;}
    },
    editable:{
      enumerable:true,
      get(){return this.type==='combobox'&&!!(this._exportFlags&262144);},
      set(v){
        if(this.type!=='combobox')return unsupported('Field.editable on non-combobox');
        const next=v?(this._exportFlags|262144):(this._exportFlags&~262144);
        if(next!==this._exportFlags){this._exportFlags=next;revision++;markFieldDirty(this);}
      }
    },
    richValue:{
      enumerable:true,
      get(){if(this._kind!=='Tx'||!this._richText)return invalidFieldGet();return cloneVal(this._richRaw);},
      set(v){
        if(this._kind!=='Tx'||!this._richText)return unsupported('Field.richValue assignment on plain field');
        if(typeof v==='string'){reformat(this);return;}
        if(!Array.isArray(v))return unsupported('Field.richValue non-array assignment');
        const previous=this._richInput,wasSetting=this._settingRich;
        this._richInput=cloneVal(v);this._settingRich=true;
        try{
          let joined='';
          for(let i=0;i<v.length;i++)joined+=textValue(this,v[i].text===undefined?'':v[i].text);
          this.value=joined;
        }finally{this._richInput=previous;this._settingRich=wasSetting;}
      }
    },
    rect:{
      get(){return widgetRect(this,0);},
      set(r){setWidgetRect(this,0,r);}
    },
    currentValueIndices:{
      get(){
        const items=this.items;
        if(!items.length)return (this._exportFlags&2097152)?[]:-1;
        const val=this.value;
        const values=Array.isArray(val)?val:[val];
        const multi=!!(this._exportFlags&2097152);
        if(!multi){
          const target=String(values[0]);
          for(let i=0;i<items.length;i++){
            const item=items[i];
            if(String(Array.isArray(item)?item[0]:item)===target)return i;
          }
          return -1;
        }
        const found=[];
        for(let i=0;i<items.length;i++){
          const item=items[i];
          const exp=String(Array.isArray(item)?item[0]:item);
          for(let j=0;j<values.length;j++){if(String(values[j])===exp){found.push(i);break;}}
        }
        return found;
      },
      set(v){
        const ids=Array.isArray(v)?v:[v];
        if(ids.some(i=>!Number.isInteger(Number(i))||Number(i)<0||Number(i)>=this.items.length))throw Error('Invalid choice index');
        this.value=(this._exportFlags&2097152)?ids.map(i=>this.getItemAt(Number(i),true)):this.getItemAt(Number(ids[0]),true);
      }
    },
    page:{
      get(){
        const w=this._widgets;
        if(w.length===1)return w[0].page;
        if(!w.length)return -1;
        const pages=new Array(w.length);
        for(let i=0;i<w.length;i++)pages[i]=w[i].page;
        return pages;
      }
    },
    calcOrderIndex:{
      get(){return data.order.indexOf(this.name);},
      set(i){
        const n=this.name;
        const old=data.order.indexOf(n);
        const target=Math.max(0,Number(i)||0);
        if(old===target)return;
        if(old>=0)data.order.splice(old,1);
        const clamped=Math.min(target,data.order.length);
        data.order.splice(clamped,0,n);
        if(old!==clamped){orderDirty=true;invalidateOrderCache();revision++;}
      }
    }
  });

  Object.assign(Field.prototype,{
    getItemAt(i,exportValue){const v=this.items[i];return Array.isArray(v)?v[exportValue?0:1]:v;},
    setItems(items){const next=items.slice();if(!sameItems(this.items,next)){revision++;markFieldDirty(this);}this.items=next;},
    clearItems(){if(this.items.length){revision++;markFieldDirty(this);}this.items=[];},
    insertItemAt(label,exp,i){this.items.splice(i===undefined?this.items.length:i,0,exp===undefined?label:[exp,label]);revision++;markFieldDirty(this);},
    deleteItemAt(i){const removed=this.items.splice(i,1);if(removed.length){revision++;markFieldDirty(this);}},
    checkThisBox(i,on){this.value=on?(this.exportValues[i]||'Yes'):'Off';},
    isBoxChecked(i){return String(this._raw)===(this.exportValues[i]||'Yes')?1:0;},
    setAction(type,code){
      const key=ACTION_KEYS[type];if(!key)return unsupported('Field.setAction '+type);
      code=String(code);
      const n=this.name;
      if(key==='C'){
        const index=data.order.indexOf(n);
        if(code&&index<0){data.order.push(n);orderDirty=true;invalidateOrderCache();revision++;}
        else if(!code&&index>=0){data.order.splice(index,1);orderDirty=true;invalidateOrderCache();revision++;}
      }
      if(key==='F')updateFormatName(n,!!code);
      if(this._actions[key]!==code){
        this._actions[key]=code;
        this._modifiedActions=this._modifiedActions||{};
        this._modifiedActions[key]=code;
        revision++;markFieldDirty(this);
      }
      for(let i=0;i<this._widgets.length;i++){
        const w=this._widgets[i];
        if(w.actions&&Object.prototype.hasOwnProperty.call(w.actions,key)){delete w.actions[key];revision++;markFieldDirty(this);}
      }
    },
    setFocus(){focusField(this.name);},
    getArray(){return [this];},
    browseForFileToSubmit(){if(this.type!=='text'||!(this._exportFlags&1048576))throw Error('File selection requires a file-select text field');if(typeof __browsePdf!=='function')return unsupported('Field.browseForFileToSubmit');const path=__browsePdf();if(path!==null)this.value=path;},
    buttonGetIcon(face=0){
      if(face!==0)return unsupported('Field.buttonGetIcon non-normal face');
      if(this._icon)return this._icon;
      let k=this._iconKey;
      if(k===undefined){k=loadIconKey?(loadIconKey(this.name)||null):null;this._iconKey=k;}
      return docIconToken(k?('hash:'+k):('field:'+this.name),this.name);
    },
    buttonSetIcon(icon,face=0){
      if(face!==0)return unsupported('Field.buttonSetIcon non-normal face');
      if(icon&&icon.asset&&iconTokens.has(icon.asset)){this._icon=assetIconToken(icon.asset);globalThis.dirty=true;revision++;markFieldDirty(this);return;}
      if(!icon||typeof icon.field!=='string')return unsupported('Field.buttonSetIcon external icon');
      this._icon=Object.isFrozen(icon)?icon:Object.freeze(Object.assign({},icon));
      revision++;markFieldDirty(this);
    },
    buttonImportIcon(cPath,nPage=0){
      if(this.type!=='button')return unsupported('Field.buttonImportIcon on non-pushbutton');
      if(typeof __iconImport!=='function')return unsupported('Field.buttonImportIcon');
      if(cPath&&typeof cPath==='object'){nPage=cPath.nPage===undefined?0:cPath.nPage;cPath=cPath.cPath;}
      const result=JSON.parse(__iconImport(JSON.stringify({path:cPath===undefined?null:String(cPath),page:Number(nPage)})));
      iconImports.push({field:this.name,code:result.code,reason:result.reason});
      if(result.code===0){const asset=Object.freeze(result.asset);iconTokens.add(asset);this._icon=assetIconToken(asset);globalThis.dirty=true;revision++;markFieldDirty(this);}
      return result.code;
    },
    buttonSetCaption(c,face=0){
      if(face!==0&&face!==1&&face!==2)throw Error('Invalid button face');
      this._captions=this._captions||{};
      this._captions[face]=String(c);
      if(face===0)this._caption=String(c);
      revision++;markFieldDirty(this);
    },
    buttonGetCaption(face=0){
      return this._captions&&this._captions[face]!==undefined?this._captions[face]:this._caption===undefined?this._captionInitial:this._caption;
    }
  });
  Object.defineProperty(Field.prototype,'_importValue',{
    value(value,spans){const previous=this._importInput;this._importInput={spans};try{this.value=value;}finally{this._importInput=previous;}}
  });

  function addField(n,x){
    const f=new Field(n,x);
    fields[n]=f;
    if(!nameSet.has(n)){names.push(n);nameSet.add(n);}
    if(f._actions.F)updateFormatName(n,true);
    removedFields.delete(n);
    return f;
  }
  if(Array.isArray(data.fieldNames)&&loadFieldData){
    const fnames=data.fieldNames;
    for(let i=0;i<fnames.length;i++){
      const n=fnames[i];
      names.push(n);
      nameSet.add(n);
    }
    if(Array.isArray(data.formatNames))formatNames=data.formatNames.slice();
    if(data.pageFieldNames)pageFieldNames=data.pageFieldNames;
  }else if(data.fields){
    const initialFieldNames=Object.keys(data.fields);
    for(let i=0;i<initialFieldNames.length;i++){
      const n=initialFieldNames[i];
      addField(n,data.fields[n]);
    }
  }

  function spawn(template,index,rename,overlay){
    const key=String(template);
    let t=data.templates&&Object.prototype.hasOwnProperty.call(data.templates,key)?data.templates[key]:null;
    if(!t)throw Error('Unknown template '+template);
    if(overlay)return unsupported('Template.spawn overlay');
    index=index===undefined?0:Number(index);rename=rename===undefined?true:!!rename;
    if(!Number.isInteger(index)||index<0||index>globalThis.numPages)throw Error('Invalid spawn page index');
    if(t===true){
      if(!loadTemplate)throw Error('Template loader unavailable for '+template);
      t=JSON.parse(loadTemplate(key));
      data.templates[key]=t;
    }
    materializeAllFields();
    pageFieldNames=null;
    const prefix=rename?'P'+index+'.'+template+'.':'';
    const tKeys=Object.keys(t.fields);
    for(let i=0;i<tKeys.length;i++)if(rename&&fields[prefix+tKeys[i]])throw Error('Duplicate template field '+prefix+tKeys[i]);
    for(let i=0;i<names.length;i++){const ws=fields[names[i]]._widgets;for(let j=0;j<ws.length;j++)if(ws[j].page>=index)ws[j].page++;}
    for(let i=0;i<tKeys.length;i++){
      const n=tKeys[i];
      const x=cloneVal(t.fields[n]),base=fields[n];
      if(base){
        x.value=base.valueAsString;x.user_name=base.userName;x.submit_name=base.submitName;x.display=base.display;
        x.text_color=cloneColor(base._textColor);x.rich_value=cloneVal(base._richRaw);
        x.rich_metadata=Object.assign({},x.rich_metadata,{defaultStyle:cloneVal(ensureDefaultStyle(base)),spans:cloneVal(base._richRaw)});
      }
      for(let wi=0;wi<x.widgets.length;wi++){
        const w=x.widgets[wi];
        if(base){
          let live=null;
          for(let bi=0;bi<base._widgets.length;bi++){const s=base._widgets[bi];if(s.id&&w.id&&s.id[0]===w.id[0]&&s.id[1]===w.id[1]){live=s;break;}}
          if(live&&live.flags!==undefined)w.flags=live.flags;
        }
        w.page=index;
      }
      if(rename){
        const added=addField(prefix+n,x);
        if(base){added._formatted=base._formatted;added._formattedRichValue=cloneVal(base._formattedRichValue);}
        added._appearanceDirty=true;
        markFieldDirty(added);
      }else{
        if(!fields[n])throw Error('Missing shared template field '+n);
        fields[n]._widgets.push(...x.widgets);
        fields[n]._appearanceDirty=true;
        markFieldDirty(fields[n]);
      }
    }
    const ordSet=ensureOrderSet();
    for(let i=0;i<t.order.length;i++){const target=prefix+t.order[i];if(!ordSet.has(target)){data.order.push(target);ordSet.add(target);orderDirty=true;}}
    invalidatePrefixCache();
    journal.push({op:'spawn',template,index,rename});
    globalThis.numPages++;globalThis.numFields=names.length;structureRevision++;revision++;
  }
  function removeField(name){
    const dotPrefix=name+'.';
    for(let i=names.length-1;i>=0;i--){
      const n=names[i];
      if(n===name||n.startsWith(dotPrefix)){
        names.splice(i,1);nameSet.delete(n);delete fields[n];dirtyFields.delete(n);removedFields.add(n);
        updateFormatName(n,false);
        const c=data.order.indexOf(n);if(c>=0){data.order.splice(c,1);orderDirty=true;}
      }
    }
    pageFieldNames=null;
    invalidatePrefixCache();invalidateOrderCache();
    gcNeeded=true;
    journal.push({op:'removeField',name});globalThis.numFields=names.length;structureRevision++;revision++;
  }
  function deletePages(first,last){
    const start=Number(typeof first==='object'?first.nStart:first===undefined?0:first),end=Number(typeof first==='object'?(first.nEnd===undefined?start:first.nEnd):last===undefined?start:last);
    if(!Number.isInteger(start)||!Number.isInteger(end)||start<0||end<start||end>=globalThis.numPages||end-start+1>=globalThis.numPages)throw Error('Invalid page deletion');
    materializeAllFields();
    pageFieldNames=null;
    const span=end-start+1;
    for(let i=names.length-1;i>=0;i--){
      const n=names[i],f=fields[n],hadWidgets=f._widgets.length>0;
      const kept=[];
      for(let j=0;j<f._widgets.length;j++){
        const w=f._widgets[j];
        if(w.page<start||w.page>end){if(w.page>end)w.page-=span;kept.push(w);}
      }
      f._widgets=kept;
      if(hadWidgets&&!kept.length){
        names.splice(i,1);nameSet.delete(n);delete fields[n];dirtyFields.delete(n);removedFields.add(n);
        updateFormatName(n,false);
        const c=data.order.indexOf(n);if(c>=0){data.order.splice(c,1);orderDirty=true;}
      }
    }
    invalidatePrefixCache();invalidateOrderCache();
    gcNeeded=true;
    journal.push({op:'deletePages',start,end});globalThis.numPages-=span;globalThis.pageNum=Math.min(globalThis.pageNum,globalThis.numPages-1);globalThis.numFields=names.length;structureRevision++;revision++;
  }
  function choiceItemMatch(f,value){
    if(f.type!=='combobox'&&f.type!=='listbox')return null;
    const target=String(value);
    for(let i=0;i<f.items.length;i++){
      const item=f.items[i];
      if(Array.isArray(item)){
        const exp=String(item[0]),label=String(item.length>1?item[1]:item[0]);
        if(exp===target||label===target)return {change:label,changeEx:exp};
      }else if(String(item)===target){
        return {change:target,changeEx:target};
      }
    }
    return null;
  }

  function FieldEvent(f,key,value,extra,richInput){
    const isKVFC=(key==='K'||key==='V'||key==='C'||key==='F');
    this.target=f;
    this.targetName=f.name;
    this.source=importActive?null:(ensureField(data.focus)||f);
    this.name=FIELD_EVENT_NAMES[key]||key;
    this.type='Field';
    this.rc=true;
    this.willCommit=key==='K';
    this.change='';
    this.selStart=0;
    this.selEnd=0;
    this._key=key;
    this._isKVFC=isKVFC;
    this._eventValue=isKVFC?String(value):value;
    this._valWritten=false;
    this._rWritten=false;
    if(f._richText){
      this._rData=richInput===undefined?((key==='K'||key==='V')?(String(value)?richChanges(value):null):cloneVal(f._richRaw||[])):cloneVal(richInput);
    }else{
      this._rData=null;
    }
    if(extra)Object.assign(this,extra);
  }
  Object.defineProperties(FieldEvent.prototype,{
    value:{
      enumerable:true,
      get(){return this._eventValue;},
      set(v){
        if(this._isKVFC){
          if(typeof v!=='string'&&typeof v!=='number'){const error=new Error('Set not possible, invalid or unknown.');error.name='InvalidSetError';throw error;}
          v=String(v);
        }
        this._eventValue=v;this._valWritten=true;
      }
    },
    richValue:{
      enumerable:true,
      get(){if(this.target.type!=='text'||!this.target._richText||!this._isKVFC)return invalidFieldGet();return cloneVal(this._rData);},
      set(v){
        if(this.target.type!=='text'||!this.target._richText)return unsupported('Event.richValue on plain field');
        if(v!==null&&!Array.isArray(v))return unsupported('Event.richValue non-array assignment');
        this._rData=cloneVal(v);this._rWritten=true;
      }
    },
    _valueWritten:{get(){return this._valWritten;}},
    _richWritten:{get(){return this._rWritten;}},
    _richData:{get(){return this._rData===null?null:cloneVal(this._rData);}}
  });

  function compileAction(code){
    let fn=actionFnCache.get(code);
    if(fn!==undefined)return fn;
    if(code.trim().length===0){fn=NOOP_FN;}
    else if(!UNSAFE_FN_RE.test(code)){
      try{fn=new Function(code);}catch(_){fn=null;}
    }else{fn=null;}
    actionFnCache.set(code,fn);
    return fn;
  }

  function eventRun(f,key,value,extra,richInput,widgetIndex) {
    let actionCode=f._actions[key];
    if(key==='D'||key==='U'||key==='Fo'||key==='Bl'||key==='E'||key==='X'){
      const idx=widgetIndex!==undefined?widgetIndex:(data.focus===f.name?(data.focusWidget||0):0);
      const w=f._widgets[idx];
      if(w&&w.actions&&Object.prototype.hasOwnProperty.call(w.actions,key))actionCode=w.actions[key];
    }
    const e=new FieldEvent(f,key,value,extra,richInput);
    if(!actionCode)return e;
    const fn=compileAction(actionCode);
    if(fn===NOOP_FN)return e;
    const previous=globalThis.event;
    globalThis.event=e;
    try {
      if(fn!==null)fn.call(globalThis);
      else (0,eval)(actionCode);
      return e;
    }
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
    try {
      let passes=0;
      do {
        pending=false;
        const ord=data.order;
        for(let i=0;i<ord.length;i++){
          const n=ord[i];
          if(typeof n!=='string')continue;
          const f=ensureField(n);
          if(!f)throw Error('Missing calculation target '+n);
          if(f._actions.C){
            const e=eventRun(f,'C',f.value);
            if(e.rc)f.value=e.value;
          }
        }
        if(++passes>8)throw Error('calculation did not settle');
      }while(pending);
      const ordSet=ensureOrderSet();
      const fmtList=ensureFormatNames().slice();
      for(let i=0;i<fmtList.length;i++){
        const n=fmtList[i];
        const f=ensureField(n);
        if(f&&f._actions.F&&(ordSet.has(n)||(formatDirty.has(n)&&typeof f.value==='number'&&!f._richText))){
          formatResult(f,eventRun(f,'F',f.value));
        }
      }
      formatDirty.clear();
    }finally{calculating=false}
  }
  // XFDF supplies incoming spans to K/V; direct richValue assignments expose
  // the previous spans instead. Validate each input shape before committing,
  // then defer automatic calculations until the document import is finished.
  function importXFDF(document) {
    if(document.cancelled){xfdfImports.push({cancelled:true});return;}
    const plan=[],ignored=[];
    for(const imported of document.fields){
      const f=ensureField(imported.name);if(!f){ignored.push(imported.name);continue;}
      if(!imported.values.length&&imported.rich_xml===null){if(f.type==='combobox'){plan.push({f,refresh:true});continue;}return unsupported('XFDF import field without a value: '+imported.name);}
      const spans=imported.rich_xml===null?null:JSON.parse(__xfdfRich(JSON.stringify({xml:imported.rich_xml,defaults:ensureDefaultStyle(f)})));
      if(spans!==null&&!f._richText)return unsupported('XFDF rich import into a plain field: '+imported.name);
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
    const f=ensureField(n);if(!f)throw Error('Unknown field '+n);if(f._readonly)throw Error('Read-only field '+n);
    data.focus=n;
    f._lastRejected=false;
    f.value=v;
    if(!f._lastRejected)globalThis.dirty=true;
    return !f._lastRejected;
  }
  function focusField(n,index){
    const f=n===null?null:ensureField(n);if(n!==null&&!f)throw Error('Unknown field '+n);
    if(f&&index===undefined){
      index=0;
      for(let i=0;i<f._widgets.length;i++){if(f._widgets[i].page>=0){index=i;break;}}
    }
    if(data.focus===n&&(!f||(data.focusWidget||0)===index))return false;
    const previous=ensureField(data.focus),previousWidget=data.focusWidget||0;data.focus=null;data.focusWidget=0;
    let ranAction=false;
    if(previous){if(hasWidgetAction(previous,'Bl',previousWidget)){ranAction=true;eventRun(previous,'Bl',previous.value,undefined,undefined,previousWidget);}}
    if(f){data.focus=n;data.focusWidget=index;const page=f._widgets[index]&&f._widgets[index].page;if(page>=0)globalThis.pageNum=page;if(hasWidgetAction(f,'Fo',index)){ranAction=true;eventRun(f,'Fo',f.value,undefined,undefined,index);}}
    return ranAction;
  }
  // Applying the desktop editor completes a user edit, including leaving the
  // field. Programmatic edit/value assignment remains a separate operation.
  function userEdit(n,v,widgetIndex){
    const index=widgetIndex!==undefined?widgetIndex:(data.focus===n?(data.focusWidget||0):undefined);
    focusField(n,index);
    lastEditCalculated=false;
    if(!edit(n,v))throw Error('Edit rejected by validation for '+n);
    const revAfterEdit=revision;
    const ranBlur=focusField(null);
    if(globalThis.calculate&&app.calculate&&(!lastEditCalculated||ranBlur||revision!==revAfterEdit))calculateNow();
    return true;
  }
  // Interactive popup selection on combobox/listbox fields fires a non-commit
  // Keystroke carrying change/changeEx before committing the selected export value.
  function selectChoice(n,v,widgetIndex){
    const f=ensureField(n);if(!f)throw Error('Unknown field '+n);if(f._readonly)throw Error('Read-only field '+n);
    const match=choiceItemMatch(f,v);
    if(!match)throw Error('Choice item not offered by '+n+': '+v);
    const index=widgetIndex!==undefined?widgetIndex:(data.focus===n?(data.focusWidget||0):undefined);
    focusField(n,index);
    const k=eventRun(f,'K',f.valueAsString,{willCommit:false,change:match.change,changeEx:match.changeEx});
    if(!k.rc){focusField(null);throw Error('Choice selection rejected for '+n);}
    lastEditCalculated=false;
    if(!edit(n,match.changeEx)){focusField(null);throw Error('Choice selection rejected by validation for '+n);}
    const revAfterEdit=revision;
    const ranBlur=focusField(null);
    if(globalThis.calculate&&app.calculate&&(!lastEditCalculated||ranBlur||revision!==revAfterEdit))calculateNow();
    return true;
  }
  function hasWidgetAction(f,key,index){
    const w=f._widgets[index];
    if(w&&w.actions&&Object.prototype.hasOwnProperty.call(w.actions,key))return !!w.actions[key];
    return !!(f._actions&&f._actions[key]);
  }
  function activate(n,index=0,modifiers={}){
    const f=ensureField(n);if(!f)throw Error('Unknown field '+n);
    const before=revision;
    const ranFocus=focusField(n,index);
    const mouse={shift:!!modifiers.shift,modifier:!!modifiers.modifier};
    const ranDown=hasWidgetAction(f,'D',index);
    if(ranDown)eventRun(f,'D',f.value,mouse,undefined,index);
    const toggled=!f._readonly&&(f.type==='checkbox'||f.type==='radiobutton');
    if(toggled)f.checkThisBox(index,f.type==='radiobutton'||!f.isBoxChecked(index));
    const ranUp=hasWidgetAction(f,'U',index);
    if(ranUp)eventRun(f,'U',f.value,mouse,undefined,index);
    if((ranFocus||toggled||ranDown||ranUp||revision!==before)&&globalThis.calculate&&app.calculate)calculateNow();
  }
  function pageWidgets(page){
    const result=[];
    const list=pageFieldNames?(pageFieldNames[String(page)]||[]):names;
    for(let i=0;i<list.length;i++){
      const n=list[i],f=ensureField(n);
      if(!f)continue;
      const ws=f._widgets;
      for(let index=0;index<ws.length;index++){
        const w=ws[index];
        if(w.page===page){
          const disp=widgetDisplay(f,index);
          if(disp!==1&&disp!==3)result.push({name:n,index,rect:w.rect,type:f.type,readonly:f._readonly});
        }
      }
    }
    return result;
  }
  function syncDesktopClock(host) {
    if(!host.desktopNow)return;
    const now=host.desktopNow();
    clock+=now-lastDesktopTick;
    lastDesktopTick=now;
  }
  const SIMPLE_GLOBAL_CALL_RE=/^\s*([A-Za-z_$][\w$]*)\s*\(\s*\)\s*;?\s*$/;
  function advance(ms) {
    if(!timers.size){clock+=ms;return;}
    const target=clock+ms;let count=0;
    while(true){
      let due=null;
      for(const t of timers.values()){
        if(t.at<=target&&(due===null||t.at<due.at||(t.at===due.at&&t.id<due.id)))due=t;
      }
      if(!due)break;
      if(count>=100)throw Error('timer budget exceeded');
      count++;clock=Math.max(clock,due.at);timers.delete(due.id);
      try{
        const m=SIMPLE_GLOBAL_CALL_RE.exec(due.code);
        if(m){
          const desc=Object.getOwnPropertyDescriptor(globalThis,m[1]);
          if(desc&&typeof desc.value==='function'){const fn=desc.value;fn();continue;}
        }
        (0,eval)(due.code);
      }catch(e){errors.push({stage:'timer',code:due.code,error:String(e),stack:e.stack});throw e}
    }clock=target;
  }
  function execDialog(def) {
    const store={},enabled={},visible={},red={},controls=[];let ended=null,focus=null;
    // Acrobat popup-edit combos retain an option map for display, but store()
    // returns the selected key as text. Ordinary popups/lists return maps.
    function storedValues(){const result=cloneVal(store);for(const c of controls){if(c.type==='edit_text'&&c.PopupEdit){const v=result[c.item_id];if(v&&typeof v==='object'){result[c.item_id]=c.SpinEdit?(Object.keys(v).filter(k=>Number(v[k])>0)[0]||''):'';}}}return result;}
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
  function fieldSnapshotEntry(f){
    const isRich=f._richText;
    const val=f._numVal;
    const valStr=String(f._raw);
    return {
      value:Array.isArray(val)?val:valStr,
      icon:f._icon&&f._icon.asset?{asset:f._icon.asset.id}:f._icon,
      caption:f._caption,
      captions:f._captions,
      actions:f._modifiedActions,
      widgets:f._widgets,
      currentValueIndices:f._kind==='Ch'?f.currentValueIndices:-1,
      textSize:f._textSize,
      alignment:f._alignment,
      multiline:f._multiline,
      textColor:f._textColor,
      fillColor:f._fillColor,
      strokeColor:f._strokeColor,
      lineWidth:f._lineWidth,
      borderStyle:f._borderStyle,
      textFont:f._textFont,
      richText:isRich,
      rawRichValue:f._richRaw,
      richValueChanged:f._richDirty&&!sameRich(f._richRaw,f._initialRichRaw),
      appearanceDirty:!!f._appearanceDirty,
      richValue:isRich?(f._formattedRichValue===null?[]:(f._formattedRichValue===undefined?f._richRaw:f._formattedRichValue)):[],
      richRenderActive:!!isRich&&f._formattedRichValue!==null,
      defaultStyle:ensureDefaultStyle(f),
      formatted:f._formatted===undefined?valStr:f._formatted,
      display:widgetDisplay(f,0),
      userName:f._userName,
      submitName:f._submitName,
      readonly:f._readonly,
      editable:f.type==='combobox'&&!!(f._exportFlags&262144),
      items:f.items
    };
  }
  function getFieldFast(n){
    if(globalThis.__nativeDocumentClosed)throw Error('Document is closed');
    n=String(n);
    if(n.indexOf('..')>=0)n=n.replace(/\.{2,}/g,'.');
    const exact=ensureField(n);
    if(exact)return exact;
    const lastCode=n.charCodeAt(n.length-1);
    if(lastCode>=48&&lastCode<=57){
      const dot=n.lastIndexOf('.');
      if(dot>0){
        const baseName=n.slice(0,dot);
        const base=ensureField(baseName);
        if(base){
          const idxStr=n.slice(dot+1);
          if(/^\d+$/.test(idxStr)){
            const index=Number(idxStr);
            if(!base._widgets[index])return null;
            return new Proxy(base,{
              get(target,key){if(key==='page')return target._widgets[index].page;if(key==='display')return widgetDisplay(target,index);if(key==='rect')return widgetRect(target,index);if(key==='setFocus')return function(){focusField(target.name,index);};return target[key]},
              set(target,key,value){if(key==='display')setWidgetDisplay(target,index,value);else if(key==='rect')setWidgetRect(target,index,value);else target[key]=value;return true}
            });
          }
        }
      }
    }
    const pmap=ensurePrefixMap();
    const childNames=pmap.get(n);
    if(!childNames||!childNames.length)return null;
    let proxy=prefixProxyCache.get(n);
    if(!proxy){
      proxy=new Proxy({name:n,getArray(){const arr=new Array(childNames.length);for(let i=0;i<childNames.length;i++)arr[i]=ensureField(childNames[i]);return arr;}},{
        get(o,k){return k in o?o[k]:ensureField(childNames[0])[k];},
        set(o,k,v){for(let i=0;i<childNames.length;i++)ensureField(childNames[i])[k]=v;return true;}
      });
      prefixProxyCache.set(n,proxy);
    }
    return proxy;
  }

  const fieldsProxy=loadFieldData?new Proxy(fields,{
    get(target,prop){return typeof prop==='string'?ensureField(prop):target[prop];},
    has(target,prop){return typeof prop==='string'?nameSet.has(prop):(prop in target);},
    ownKeys(){return names.slice();},
    getOwnPropertyDescriptor(target,prop){
      if(typeof prop==='string'&&nameSet.has(prop)){ensureField(prop);return Object.getOwnPropertyDescriptor(target,prop);}
      return Object.getOwnPropertyDescriptor(target,prop);
    }
  }):fields;

  return {activate,focusField,userEdit,selectChoice,pageWidgets,widgetDisplay,setWidgetDisplay,widgetRect,setWidgetRect,menuItems,popup,getField:getFieldFast,
    get revision(){return revision},
    get structureRevision(){return structureRevision},
    get bookmarksRevision(){return bookmarksRevision},
    get consoleRevision(){return consoleRevision},
    markDirty(){revision++},
    markBookmarksDirty(){bookmarksRevision++;revision++},
    recordError(e){errors.push(e)},
    takeGcNeeded(){const v=gcNeeded;gcNeeded=false;return v;},
    fields:fieldsProxy,names,data,menus,gaps,errors,source,unsupported,gap,calculateNow,edit,advance,execDialog,invokeMenu,command,spawn,removeField,deletePages,importXFDF,
    consoleView(){return cloneVal(consoleState)},
    highlightState(){return {enabled:!!__appState.runtimeHighlight,color:cloneVal(__appState.runtimeHighlightColor||['RGB',0.9,0.9,1])}},
    consoleVisible(visible){const next=!!visible;if(consoleState.visible!==next){consoleState.visible=next;consoleRevision++;}},
    consolePrint(message){consoleState.messages.push({document:data.file,text:message});consoleRevision++;__log(message)},
    consoleClear(){if(consoleState.messages.length){consoleState.messages.length=0;consoleRevision++;}},
    dataObjects(){return cloneVal(data.attachments||[])},
    exportDataObject(params){if(typeof params==='string')params={cName:params};const result=JSON.parse(__attachment(JSON.stringify(params)));attachmentExports.push(result);},
    print(params){const result=JSON.parse(__print(JSON.stringify({params,state:JSON.parse(__host.snapshot())})));printJobs.push(result);return undefined},
    finishStartupLoad(){startupLoad=false},
    // Sample the same monotonic clock on registration and on each desktop
    // frame. Overdue callbacks run later on the worker via advance(0).
    desktopNow:null,
    desktopTimersDue(){
      syncDesktopClock(this);
      for(const timer of timers.values())if(timer.at<=clock)return true;
      return false;
    },
    desktopFramePoll(){
      syncDesktopClock(this);
      let due=false;
      for(const timer of timers.values())if(timer.at<=clock){due=true;break;}
      return [revision,!!globalThis.dirty,globalThis.pageNum,due,consoleRevision,!!consoleState.visible];
    },
    ready(){
      let n=0;
      while(true){
        // A validation or resume dialog can spend time between frames.
        // Account for it once before advancing to the next virtual deadline.
        syncDesktopClock(this);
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
    snapshot(){
      materializeAllFields();
      const o={__structure:journal,__order:data.order},assets={};
      if(data.bookmarksChanged)o.__bookmarks=bookmarkRoot;
      for(let i=0;i<names.length;i++){
        const n=names[i],f=fields[n];
        o[n]=fieldSnapshotEntry(f);
        if(f._icon&&f._icon.asset)assets[f._icon.asset.id]=f._icon.asset;
      }
      if(Object.keys(assets).length)o.__iconAssets=assets;
      return JSON.stringify(o);
    },
    snapshotDelta(){
      const dirtyList=[];
      const dirtyObj={};
      const assets={};
      for(const n of dirtyFields){
        const f=fields[n];
        if(!f)continue;
        dirtyList.push(n);
        if(!f._metaDirty&&!f._richText&&f._kind!=='Ch'){
          const val=f._numVal;
          const valStr=String(f._raw);
          dirtyObj[n]={
            value:Array.isArray(val)?val:valStr,
            formatted:f._formatted===undefined?valStr:f._formatted,
            appearanceDirty:!!f._appearanceDirty
          };
        }else{
          dirtyObj[n]=fieldSnapshotEntry(f);
          if(f._icon&&f._icon.asset)assets[f._icon.asset.id]=f._icon.asset;
        }
      }
      const out={__structure:journal,__dirtyFields:dirtyList,fields:dirtyObj};
      if(orderDirty)out.__order=data.order;
      if(removedFields.size)out.__removed=Array.from(removedFields);
      if(data.bookmarksChanged)out.__bookmarks=bookmarkRoot;
      else out.__bookmarksUnchanged=true;
      if(Object.keys(assets).length)out.__iconAssets=assets;
      return JSON.stringify(out);
    },
    timer(code,ms){
      const id=++timerId;
      // Probes, server sessions and startup use the virtual clock alone.
      const now=clock+(this.desktopNow?this.desktopNow()-lastDesktopTick:0);
      timers.set(id,{id,code:String(code),at:now+Math.max(1,Number(ms)||1),startup:startupLoad});
      return id;
    },
    clear(id){timers.delete(id)},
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
const __STANDARD_INFO_KEYS=Object.freeze({
  title:'Title',author:'Author',authors:'Authors',contactemail:'ContactEmail',
  subject:'Subject',keywords:'Keywords',creator:'Creator',producer:'Producer',
  creationdate:'CreationDate',moddate:'ModDate',trapped:'Trapped'
});
const __PLAIN_DECIMAL_RE=/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)$(?![\s\S])/;
function __docInfo(data){
  return new Proxy(data,{get(target,key,receiver){
    if(typeof key!=='string')return Reflect.get(target,key,receiver);
    const candidate=__STANDARD_INFO_KEYS[key.toLowerCase()];
    if(candidate){
      const value=Object.prototype.hasOwnProperty.call(target,candidate)?target[candidate]:'';
      return value!==''&&(candidate==='CreationDate'||candidate==='ModDate')?__pdfInfoDate(value):Array.isArray(value)?value.slice():value;
    }
    const value=Reflect.has(target,key)?Reflect.get(target,key,receiver):'';
    if(value==='true'||value==='false')return value==='true';
    // Reader accepts plain decimal metadata, but keeps exponents/whitespace text.
    // The final guard also rejects the trailing line terminators accepted by $.
    return typeof value==='string'&&__PLAIN_DECIMAL_RE.test(value)?Number(value):value;
  },set(){return __host.unsupported('Doc.info metadata mutation/persistence')},deleteProperty(){return __host.unsupported('Doc.info metadata mutation/persistence')},defineProperty(){return __host.unsupported('Doc.info metadata mutation/persistence')}});
}
Object.assign(globalThis,{
  toString(){return '[object Doc]'},
  closeDoc(discard=false){if(typeof __closeDocument!=='function')return __host.unsupported('Doc.closeDoc');return __closeDocument(!!discard)},
  bringToFront(){if(typeof __frontDocument!=='function')return __host.unsupported('Doc.bringToFront');return __frontDocument()},
  info:__docInfo(__host.data.info),documentFileName:__host.data.file,path:__host.data.path,
  numPages:__host.data.pages,numFields:__host.names.length,calculate:true,delay:false,dirty:false,pageNum:0,
  getField:__host.getField,
  getDataObject(name){const found=__host.dataObjects().filter(d=>d.name===name);if(!found.length)throw Error('Unknown data object '+name);return found[0]},
  exportDataObject:__host.exportDataObject,
  exportAsXFDFStr(options={}){if(globalThis.__nativeDocumentClosed)throw Error('Document is closed');if(!options||typeof options!=='object'||Array.isArray(options))return __host.unsupported('Doc.exportAsXFDFStr positional options');return __xfdfExport(JSON.stringify({options,href:String(path||documentFileName||''),fields:__host.names.map(name=>{const f=__host.fields[name];return {name,type:f.type,flags:f._exportFlags,value:Array.isArray(f.value)?f.value:f.valueAsString,rich:f._richText?f._richRaw:null,defaultStyle:f._defaultStyle||{alignment:f._alignment,fontFamily:[f._textFont],fontStretch:'normal',fontStyle:'normal',fontWeight:400,textColor:['RGB',0,0,0],textSize:f._textSize}}})}))},
  importAnXFDF(path){if(globalThis.__nativeDocumentClosed)throw Error('Document is closed');if(path&&typeof path==='object')path=path.cPath;return __host.importXFDF(JSON.parse(__xfdfRead(path===undefined?'':String(path))))},
  importDataObject(){return __host.unsupported('Doc.importDataObject')},
  getNthFieldName(i){return __host.names[i]},calculateNow:__host.calculateNow,
  resetForm(list){if(typeof list==='string')list=[list];for(let i=0;i<__host.names.length;i++){const n=__host.names[i];if(!list||list.some(x=>n===x||n.startsWith(x+'.')))__host.fields[n].value=__host.fields[n].defaultValue;}},
  getTemplate(n){return __host.data.templates&&Object.prototype.hasOwnProperty.call(__host.data.templates,n)&&__host.data.templates[n]?{name:n,spawn(index,rename,overlay){return __host.spawn(n,index,rename,overlay)}}:null},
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
  function changed(){__host.data.bookmarksChanged=true;globalThis.dirty=true;__host.markBookmarksDirty();}
  const children=(node.children||[]).map(child=>__bookmark(child,node));node.children=children;
  for(const property of ['name','open','style','color']){let value=node[property];if(value===undefined)value=({name:'',open:false,style:0,color:['RGB',0,0,0]})[property];Object.defineProperty(node,property,{enumerable:true,get(){return value},set(v){if(JSON.stringify(v)!==JSON.stringify(value)){value=v;changed()}}});}
  node.execute=function(){const previous=globalThis.event;globalThis.event={type:'Bookmark',name:'Mouse Up',target:this,rc:true};try{if(this.code)return (0,eval)(this.code);if(this.destinationPage!==undefined){if(this.destinationApproximate)__host.gap('Bookmark destination zoom/position');pageNum=this.destinationPage;}else if(this.unsupportedAction)return __host.unsupported('Bookmark action '+this.unsupportedAction);}finally{globalThis.event=previous}};
  node.setAction=function(code){this.code=String(code);this.actionChanged=true;delete this.destinationPage;changed()};
  node.createChild=function(o,expr,index){if(typeof o==='string')o={cName:o,cExpr:expr,nIndex:index};const at=o.nIndex===undefined?0:Number(o.nIndex);if(!Number.isInteger(at)||at<0||at>this.children.length)throw Error('Invalid bookmark insertion index');this.children.splice(at,0,__bookmark({name:String(o.cName||''),code:o.cExpr===undefined?'':String(o.cExpr),actionChanged:true,children:[]},this));changed()};
  node.remove=function(){if(!parent)throw Error('Cannot remove bookmark root');const index=parent.children.indexOf(this);if(index>=0){parent.children.splice(index,1);changed()}};
  return node;
}
var bookmarkRoot=__bookmark(__host.data.bookmarks);
delete __host.data.fields;delete __host.data.fieldNames;delete __host.data.formatNames;delete __host.data.pageFieldNames;delete __host.data.info;delete __host.data.bookmarks;delete __host.data.actionStrings;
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
