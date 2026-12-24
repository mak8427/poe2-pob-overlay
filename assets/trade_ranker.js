(() => {
const API = 'http://127.0.0.1:__PORT__';
const BOOKMARKLET_VER = __BOOKMARKLET_VER__;
const DEFAULT_DIV_RATE = __DIV_RATE__;
const DID = 'pob2-rank-drawer';
const SID = 'pob2-rank-style';
const BATCH_SIZE = 80;
const CLIENT_ID = window.__pob2rClientId || (window.__pob2rClientId = 'p2r_' + Date.now().toString(36) + '_' + Math.random().toString(36).slice(2, 8));

if (window.__pob2rCleanup) {
  try { window.__pob2rCleanup(); } catch (_) {}
}

const lsGet = k => { try { return localStorage.getItem(k); } catch (_) { return null; } };
const lsSet = (k, v) => { try { localStorage.setItem(k, v); } catch (_) {} };
const lsDel = k => { try { localStorage.removeItem(k); } catch (_) {} };

const esc = s => String(s ?? '')
  .replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
  .replace(/"/g, '&quot;').replace(/'/g, '&#39;');
const safeTier = t => /^(?:GOD|[SABC]|SKIP)$/.test(t) ? t : 'C';
const safeFresh = f => /^(?:INSTANT|HOT|FRESH|RECENT|STALE|AFK|DND|OFFLINE)$/.test(f) ? f : 'RECENT';
const fmtPct = v => (+(v || 0) >= 0 ? '+' : '') + (+(v || 0)).toFixed(1) + '%';
const stripMarkup = s => String(s || '').replace(/\[([^\]|]+)\|([^\]]+)\]/g, '$2').replace(/\[([^\]]+)\]/g, '$1');
const normSpace = s => String(s || '').replace(/\s+/g, ' ').trim();
const r1 = v => Math.round(v * 10) / 10;
const r2 = v => Math.round(v * 100) / 100;
const posNum = v => (Number.isFinite(+v) && +v > 0 ? +v : 0);
const qs = (el, s) => el.querySelector(s);
const qa = (el, s) => el.querySelectorAll(s);

let st = document.getElementById(SID);
if (!st) {
  st = document.createElement('style');
  st.id = SID;
  document.head.appendChild(st);
}
st.textContent = `
#pob2-rank-drawer{position:fixed;top:56px;right:14px;width:430px;max-height:86vh;z-index:999999;background:#0d0c0ff7;border:1px solid #7d623b;box-shadow:0 14px 40px #000d;color:#dfd6c3;font:12px/1.35 system-ui,-apple-system,sans-serif;display:flex;flex-direction:column;border-radius:3px}
#pob2-rank-drawer *{box-sizing:border-box}
.p2r-hdr{display:flex;align-items:center;gap:8px;padding:9px 11px;background:linear-gradient(180deg,#201a14,#141112);border-bottom:1px solid #6b5230}
.p2r-title{font:700 13px/1.2 inherit;color:#e6c485;letter-spacing:.6px;flex:1}
.p2r-btn,.p2r-pill{border-radius:2px;cursor:pointer;font-size:11px}
.p2r-btn{background:#241e18;border:1px solid #6b5230;color:#e6c485;padding:3px 8px}
.p2r-btn:hover{background:#352b20}
.p2r-banner{display:none;padding:6px 11px;background:#c89a4b29;border-bottom:1px solid #c2954d;color:#f5d593;font-size:11px}
.p2r-banner.show{display:block}
.p2r-banner a{color:#fde68a;font-weight:700;text-decoration:underline}
.p2r-bar{display:flex;flex-wrap:wrap;gap:5px;padding:8px 11px;border-bottom:1px solid #2e2620;background:#131115;align-items:center}
.p2r-sel{background:#1c191f;color:#efe5ce;border:1px solid #59462b;padding:3px 6px;border-radius:2px;font-size:11px;flex:1;min-width:140px}
.p2r-pill{background:#1b181e;color:#bfb49d;border:1px solid #3a3028;padding:3px 7px}
.p2r-pill:hover{border-color:#7d623b}
.p2r-pill.on{background:#382a17;color:#f5d593;border-color:#c2954d;font-weight:600}
.p2r-pill.q20-on{background:#2d1f3d;color:#e9d5ff;border-color:#a855f7;font-weight:600}
.p2r-pill.auto-on{background:#123524;color:#86efac;border-color:#34d399;font-weight:600}
.p2r-div-wrap{display:inline-flex;align-items:center;gap:4px;font-size:11px;color:#bfb49d;background:#1b181e;border:1px solid #3a3028;padding:2px 6px;border-radius:2px}
.p2r-div-in{width:46px;background:#121015;color:#f5d593;border:1px solid #59462b;border-radius:2px;padding:1px 4px;font-size:11px;text-align:center}
.p2r-meta{padding:5px 11px;font-size:11px;color:#9d927f;border-bottom:1px solid #241e1a;display:flex;justify-content:space-between;gap:8px}
.p2r-list{overflow-y:auto;flex:1;padding:6px 8px;display:flex;flex-direction:column;gap:5px}
.p2r-item{background:#17151a;border:1px solid #2c2520;border-left:3px solid #666;padding:7px 8px;border-radius:2px}
.p2r-item.t-GOD{border:1px solid #e879f9;border-left:4px solid #facc15;background:linear-gradient(90deg,#c026d329,#f59e0b1f);box-shadow:0 0 14px #d946ef38}
.p2r-item.t-S{border-left-color:#f59e0b;background:#f59e0b14}
.p2r-item.t-A{border-left-color:#34d399;background:#34d3990f}
.p2r-item.t-B{border-left-color:#60a5fa}
.p2r-item.t-C{border-left-color:#9ca3af;opacity:.88}
.p2r-item.t-SKIP{border-left-color:#ef4444;opacity:.62}
.p2r-top,.p2r-sub{display:flex;align-items:center;gap:6px}
.p2r-tier{font:800 11px/1.3 inherit;padding:1px 6px;border-radius:2px;min-width:24px;text-align:center}
.p2r-tier.t-GOD{background:linear-gradient(135deg,#facc15,#e879f9);color:#12081a;letter-spacing:.4px}
.p2r-tier.t-S{background:#f59e0b;color:#111}
.p2r-tier.t-A{background:#10b981;color:#061a12}
.p2r-tier.t-B{background:#3b82f6;color:#fff}
.p2r-tier.t-C{background:#4b5563;color:#eee}
.p2r-tier.t-SKIP{background:#7f1d1d;color:#fecaca}
.p2r-name,.p2r-elip{flex:1;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.p2r-name{font-weight:600;color:#f1e4c6}
.p2r-price{color:#eab308;font-weight:700;font-size:11px;white-space:nowrap}
.p2r-stats{display:flex;flex-wrap:wrap;gap:8px;margin-top:4px;font-size:11px}
.p2r-pos{color:#4ade80;font-weight:600}
.p2r-neg{color:#f87171;font-weight:600}
.p2r-neu{color:#b6ac99}
.p2r-rk{color:#8f8472;font-size:11px}
.p2r-sub{margin-top:4px;font-size:10.5px;color:#9b907c}
.p2r-fresh{padding:0 4px;border-radius:2px;font-weight:700;font-size:10px}
.p2r-fresh.HOT,.p2r-fresh.INSTANT{background:#14532d;color:#86efac}
.p2r-fresh.FRESH{background:#1e3a5f;color:#93c5fd}
.p2r-fresh.RECENT{background:#27242b;color:#c7bba4}
.p2r-fresh.STALE,.p2r-fresh.AFK,.p2r-fresh.DND,.p2r-fresh.OFFLINE{background:#451a03;color:#fdba74}
.p2r-hi,.p2r-blk{margin-top:3px;font-size:10.5px}
.p2r-hi{color:#c7bba4;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.p2r-res{color:#fcd34d}
.p2r-blk{color:#fca5a5}
.p2r-msg{padding:12px;color:#9d927f}
.p2r-err{padding:12px;color:#fca5a5}
.p2r-inline-badge{display:inline-flex;align-items:center;gap:8px;padding:3px 9px;margin:4px 0 2px;border-radius:2px;font:600 11.5px/1.3 system-ui,sans-serif;background:#16141a;border:1px solid #6b5230;color:#efe5ce}
.p2r-inline-badge.t-GOD{border-color:#e879f9;box-shadow:0 0 14px #e879f973}
.p2r-inline-badge.t-S{border-color:#f59e0b;box-shadow:0 0 10px #f59e0b47}
.p2r-inline-badge.t-A{border-color:#34d399}
.p2r-inline-badge.t-SKIP{border-color:#7f1d1d;opacity:.7}
.p2r-pulse{outline:2px solid #f59e0b!important;box-shadow:0 0 24px #f59e0b99!important;transition:outline .4s}
`;

function collectModText(node, parts) {
  if (!node) return;
  if (node.nodeType === 3) { if (node.nodeValue) parts.push(node.nodeValue); return; }
  if (node.nodeType !== 1) return;
  if (node.tagName === 'BR') { parts.push('\n'); return; }
  if (node.matches?.('.lc.l,.lc.r,.t')) return;
  for (const k of node.childNodes) collectModText(k, parts);
}

function cleanModLines(el) {
  const parts = [];
  collectModText(el, parts);
  return parts.join('').split('\n').map(normSpace).filter(Boolean);
}

const CLASS_MAP = (
  'one hand maces?:One Hand Maces;two hand maces?:Two Hand Maces;one hand swords?:One Hand Swords;' +
  'two hand swords?:Two Hand Swords;one hand axes?:One Hand Axes;two hand axes?:Two Hand Axes;' +
  'body armours?:Body Armours;daggers?:Daggers;claws?:Claws;talismans?:Talismans;' +
  'tower shields?|crest shields?|targes?|shields?:Shields;bucklers?:Bucklers;focuses|focus|foci:Foci;' +
  'quivers?:Quivers;crossbows?:Crossbows;quarterstaff|quarterstaves|warstaff|warstaves:Quarterstaves;' +
  'bows?|shortbow|longbow:Bows;wands?:Wands;staff|staves:Staves;sceptres?:Sceptres;spears?:Spears;flails?:Flails;' +
  'amulets?:Amulets;rings?:Rings;belts?|sash:Belts;charms?:Charms;jewels?:Jewels;waystones?:Waystones;' +
  'gloves?|gauntlets?|mitts?|wraps?|bracers?|cuffs?:Gloves;' +
  'boots?|greaves?|shoes?|slippers?|sandals?|sabatons?|leggings?:Boots;' +
  'helmets?|greathelm|helm|crown|hood|circlet|tiara|mask|cap|visage|casque|sallet|bascinet|coif|tricorne|burgonet|barbute:Helmets;' +
  'cuirass|brigandine|doublet|jacket|garb|vestment|vest|robe|mantle|raiment|coat|tunic|jerkin|regalia|hauberk|lamellar|scalemail|chainmail|ringmail|plate|mail:Body Armours'
).split(';').map(s => { const i = s.lastIndexOf(':'); return [new RegExp('\\b(?:' + s.slice(0, i) + ')\\b'), s.slice(i + 1)]; });

const EXACT_CLASS_MAP = Object.assign(Object.create(null), { warstaves: 'Quarterstaves' });
for (const [k, c] of (
  'one hand mace:One Hand Maces;two hand mace:Two Hand Maces;one hand sword:One Hand Swords;two hand sword:Two Hand Swords;' +
  'one hand axe:One Hand Axes;two hand axe:Two Hand Axes;dagger:Daggers;claw:Claws;talisman:Talismans;' +
  'shield:Shields;buckler:Bucklers;focus:Foci;quiver:Quivers;crossbow:Crossbows;quarterstaff:Quarterstaves;warstaff:Quarterstaves;' +
  'bow:Bows;wand:Wands;staff:Staves;sceptre:Sceptres;spear:Spears;flail:Flails;body armour:Body Armours;' +
  'helmet:Helmets;glove:Gloves;boot:Boots;amulet:Amulets;ring:Rings;belt:Belts;charm:Charms;jewel:Jewels;waystone:Waystones'
).split(';').map(s => s.split(':'))) { EXACT_CLASS_MAP[k] = c; EXACT_CLASS_MAP[c.toLowerCase()] = c; }

const EXT_CAT_MAP = Object.assign(Object.create(null), {
  onemace: 'One Hand Maces', twomace: 'Two Hand Maces', onesword: 'One Hand Swords', twosword: 'Two Hand Swords',
  oneaxe: 'One Hand Axes', twoaxe: 'Two Hand Axes', dagger: 'Daggers', claw: 'Claws', talisman: 'Talismans',
  bow: 'Bows', crossbow: 'Crossbows', wand: 'Wands', staff: 'Staves', warstaff: 'Quarterstaves', quarterstaff: 'Quarterstaves',
  sceptre: 'Sceptres', spear: 'Spears', flail: 'Flails', chest: 'Body Armours', helmet: 'Helmets',
  gloves: 'Gloves', boots: 'Boots', shield: 'Shields', buckler: 'Bucklers', focus: 'Foci', quiver: 'Quivers',
  amulet: 'Amulets', ring: 'Rings', belt: 'Belts', charm: 'Charms', jewel: 'Jewels', jewels: 'Jewels',
  waystone: 'Waystones', life: 'Life Flasks', mana: 'Mana Flasks'
});

const FRAME_TYPE_MAP = Object.assign(Object.create(null), { 0: 'Normal', 1: 'Magic', 2: 'Rare', 3: 'Unique', 9: 'Unique' });

function mapClass(txt) {
  const t = (txt || '').toLowerCase();
  for (const [re, cls] of CLASS_MAP) if (re.test(t)) return cls;
  return '';
}

function mapExactClass(txt) {
  return EXACT_CLASS_MAP[normSpace(txt).toLowerCase()] || '';
}

function mapExtendedCategory(ext) {
  if (!ext || typeof ext !== 'object') return '';
  if (Array.isArray(ext.subcategories)) {
    for (const sc of ext.subcategories) {
      const k = String(sc || '').toLowerCase();
      if (EXT_CAT_MAP[k]) return EXT_CAT_MAP[k];
    }
  }
  const cat = String(ext.category || '').toLowerCase();
  return EXT_CAT_MAP[cat] || '';
}

function extractReqLines(t) {
  const out = [];
  const lm = t.match(/Level\s*:?\s*(\d+)/i);
  const sm = t.match(/(\d+)\s*(?:\([^)]*\)\s*)?Str\b|\bStr\s*:?\s*(\d+)/i);
  const dm = t.match(/(\d+)\s*(?:\([^)]*\)\s*)?Dex\b|\bDex\s*:?\s*(\d+)/i);
  const im = t.match(/(\d+)\s*(?:\([^)]*\)\s*)?Int\b|\bInt\s*:?\s*(\d+)/i);
  if (lm) out.push('Level: ' + lm[1]);
  if (sm) out.push('Str: ' + (sm[1] || sm[2]));
  if (dm) out.push('Dex: ' + (dm[1] || dm[2]));
  if (im) out.push('Int: ' + (im[1] || im[2]));
  return out;
}

function buildItemText(o) {
  const lines = [];
  if (o.cls) lines.push('Item Class: ' + o.cls);
  lines.push('Rarity: ' + o.rarity);
  if (o.name) lines.push(o.name);
  if (o.base && o.base !== o.name) lines.push(o.base);
  if (o.props.length) lines.push('--------', ...o.props);
  if (o.reqs.length) lines.push('--------', 'Requirements:', ...o.reqs);
  if (o.socks > 0) lines.push('--------', 'Sockets: ' + Array(o.socks).fill('S').join(' '));
  if (o.ilvl) lines.push('--------', o.ilvl);
  for (const g of o.groups) if (g.length) lines.push('--------', ...g);
  if (o.unid) lines.push('--------', 'Unidentified');
  if (o.doubleCorr) lines.push('--------', 'Twice Corrupted');
  else if (o.corr) lines.push('--------', 'Corrupted');
  if (o.sanctified) lines.push('--------', 'Sanctified');
  if (o.mirrored) lines.push('--------', 'Mirrored');
  return lines.join('\n');
}

function isRuneSocket(s) {
  if (!s || typeof s !== 'object') return true;
  const t = String(s.type || '').toLowerCase();
  const a = String(s.attr || '').toUpperCase();
  const c = String(s.sColour || '').toUpperCase();
  return t !== 'jewel' && a !== 'J' && c !== 'J';
}

function countDomRuneSockets(row) {
  return [...qa(row, '.sockets .socket,.left .socket')]
    .filter(s => !/jewel/i.test(typeof s.className === 'string' ? s.className : ''))
    .length;
}

function extractPrice(row) {
  const pe = qs(row, '.price,.price-block,[class*="price"]');
  if (!pe) {
    const m = (row.textContent || '').match(/(?:Exact Price|Asking Price|~b\/o|~price)[:\s]*([0-9.,]+(?:\s*\/\s*[0-9.,]+)?\s*[×x]?\s*[A-Za-z ]{2,24})/i);
    return m ? normSpace(m[1]) : '';
  }
  const txt = normSpace(pe.textContent);
  const img = qs(pe, 'img[title],img[alt]');
  const cur = img ? (img.getAttribute('title') || img.getAttribute('alt') || '').trim() : '';
  return (cur && !txt.toLowerCase().includes(cur.toLowerCase())) ? (txt + ' ' + cur).trim() : txt;
}

const rowMap = new Map();
let synthIdx = Number.isFinite(window.__pob2rSynthIdx) ? window.__pob2rSynthIdx : 0;
let stamping = false;

const isInsideDrawer = n => {
  if (!n) return false;
  const el = n.nodeType === 1 ? n : n.parentElement;
  return Boolean(el && (el.id === DID || el.closest?.('#' + DID)));
};
const isRelevantMutationNode = n => Boolean(
  n && n.nodeType === 1 && !n.classList.contains('p2r-inline-badge') && !isInsideDrawer(n)
);

function discoverCandidateRows() {
  const seen = new Set(), res = [];
  const add = el => {
    if (!el || el === document.body || el === document.documentElement || el.id === DID || el.closest?.('#' + DID) || el.classList?.contains('row-total') || seen.has(el)) return;
    seen.add(el);
    res.push(el);
  };
  for (const sel of ['.resultset .row[data-id]', '.results .row[data-id]', '.row[data-id]', '.resultset .row:not(.row-total)', '.results .row:not(.row-total)']) {
    const found = qa(document, sel);
    if (found.length) {
      for (const el of found) {
        if (qs(el, '.middle,.price,.direct-btn,.copy,.lc,.itemHeader,.itemPopupContainer,.itemBoxContent')) add(el);
      }
      if (res.length) return res;
    }
  }
  for (const b of qa(document, '.direct-btn,.copy')) {
    const host = b.closest('.row,[data-id],.resultset>div,.results>div');
    if (host) add(host);
  }
  return res;
}

function getVueItemRecord(row) {
  for (const el of [row, qs(row, '.middle'), row.firstElementChild]) {
    if (!el) continue;
    try {
      const v2 = el.__vue__;
      if (v2) {
        if (v2.item && (v2.item.typeLine || v2.item.baseType || v2.item.item)) {
          return v2.item.item ? v2.item : { item: v2.item, listing: v2.listing || v2.item.listing, id: v2.itemId || v2.id };
        }
        if (v2.$props?.item) {
          const p = v2.$props.item;
          return p.item ? p : { item: p, listing: v2.$props.listing || p.listing, id: v2.$props.itemId || v2.$props.id };
        }
      }
      const v3 = el.__vueParentComponent;
      const p = v3?.props && (v3.props.item || v3.props.result || v3.props.data);
      if (p && (p.item || p.typeLine || p.baseType)) {
        return p.item ? p : { item: p, listing: v3.props.listing || p.listing, id: v3.props.id || p.id };
      }
    } catch (_) {}
  }
  return null;
}

const MOD_KEYS = [
  ['enchantMods', '.enchantMod', '(enchant)'],
  ['runeMods', '.runeMod', '(rune)'],
  ['implicitMods', '.implicitMod', '(implicit)'],
  ['fracturedMods', '.fracturedMod', '(fractured)'],
  ['explicitMods', '.explicitMod', ''],
  ['desecratedMods', '.desecratedMod', '(desecrated)'],
  ['craftedMods', '.craftedMod', '(crafted)']
];

function rawTextFromVueItem(item) {
  if (!item || (!item.typeLine && !item.baseType)) return '';
  const rarity = Object.hasOwn(FRAME_TYPE_MAP, item.frameType) ? FRAME_TYPE_MAP[item.frameType] : 'Rare';
  const name = (item.name || '').trim();
  const base = (item.baseType || item.typeLine || '').trim();
  let cls = mapExtendedCategory(item.extended);
  const props = [];
  for (const p of (Array.isArray(item.properties) ? item.properties : [])) {
    if (!p?.name) continue;
    const nm = stripMarkup(p.name);
    const rawVals = Array.isArray(p.values) ? p.values.map(v => Array.isArray(v) ? String(v[0] ?? '') : String(v ?? '')) : [];
    const vals = rawVals.filter(Boolean);
    if (p.displayMode === 3) {
      const interp = nm.replace(/\{(\d+)\}/g, (m, idx) => (rawVals[+idx] !== undefined ? rawVals[+idx] : m));
      props.push(normalizePropLine(interp));
    } else if (vals.length) {
      props.push(normalizePropLine(nm + ': ' + vals.join(', ')));
    } else if (!cls) {
      cls = mapClass(nm);
    }
  }
  if (!cls) cls = mapClass(base);
  const reqs = [];
  for (const r of (Array.isArray(item.requirements) ? item.requirements : [])) {
    if (r?.name && r.values?.length) reqs.push(stripMarkup(r.name) + ': ' + (Array.isArray(r.values[0]) ? r.values[0][0] : r.values[0]));
  }
  const groups = MOD_KEYS.map(([k, , suf]) => {
    const arr = item[k];
    if (!Array.isArray(arr) || !arr.length) return [];
    const g = [];
    for (const raw of arr) for (const ln of String(raw || '').split('\n')) {
      const clean = stripMarkup(ln).trim();
      if (clean) g.push(suf ? clean + ' ' + suf : clean);
    }
    return g;
  });
  if (Array.isArray(item.grantedSkills) && item.grantedSkills.length) {
    const gs = [];
    for (const s of item.grantedSkills) {
      if (typeof s === 'string') {
        const clean = stripMarkup(s).trim();
        if (clean) gs.push(/^Grants Skill\s*:/i.test(clean) ? clean : 'Grants Skill: ' + clean);
      } else if (s && typeof s === 'object') {
        const vals = Array.isArray(s.values) ? s.values.map(v => Array.isArray(v) ? String(v[0] || '') : String(v || '')).filter(Boolean) : [];
        const nm = stripMarkup(s.name || '').trim();
        if (vals.length) gs.push((nm || 'Grants Skill') + ': ' + vals.join(', '));
        else if (nm) gs.push(/^Grants Skill\s*:/i.test(nm) ? nm : 'Grants Skill: ' + nm);
      }
    }
    if (gs.length) groups[2].unshift(...gs.map(g => /\(implicit\)$/i.test(g) ? g : g + ' (implicit)'));
  }
  return buildItemText({
    cls, rarity, name, base, props, reqs,
    socks: Array.isArray(item.sockets) ? item.sockets.filter(isRuneSocket).length : 0,
    ilvl: item.ilvl ? 'Item Level: ' + item.ilvl : '',
    groups, unid: item.identified === false,
    doubleCorr: Boolean(item.doubleCorrupted),
    corr: Boolean(item.corrupted || item.doubleCorrupted),
    sanctified: Boolean(item.sanctified),
    mirrored: Boolean(item.duplicated || item.mirrored)
  });
}

function collectVisualLines(root) {
  const entries = [], blockTags = new Set(['DIV', 'P', 'LI', 'TR', 'H1', 'H2', 'H3', 'H4', 'SECTION', 'HEADER']);
  let curParts = [], curCls = '';
  const flush = () => {
    const joined = curParts.join(''), cls = curCls;
    curParts = []; curCls = '';
    for (const sub of joined.split('\n')) { const t = normSpace(sub); if (t) entries.push({ text: t, cls }); }
  };
  const walk = (node, ancCls) => {
    if (!node) return;
    if (node.nodeType === 3) { if (node.nodeValue) { curParts.push(node.nodeValue); if (!curCls && ancCls) curCls = ancCls; } return; }
    if (node.nodeType !== 1) return;
    const tag = node.tagName;
    if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'BUTTON') return;
    if (tag === 'BR') { flush(); return; }
    const cls = (typeof node.className === 'string' ? node.className : '').toLowerCase();
    if (node.matches?.('.lc.l,.lc.r,.t,.p2r-inline-badge,.right,.btns,.price,.info,.profile-link,.status') || /\b(?:lc-l|lc-r|tier|range)\b/.test(cls)) return;
    const combinedCls = (ancCls ? ancCls + ' ' : '') + cls;
    const isBlock = blockTags.has(tag);
    if (isBlock) flush();
    for (const k of node.childNodes) walk(k, combinedCls);
    if (isBlock) flush();
  };
  walk(root, '');
  flush();
  return entries;
}

const isPropLineText = t => /^(?:Quality|Armour|Evasion(?: Rating)?|Energy Shield|Block Chance|Chance to Block|Physical Damage|Fire Damage|Cold Damage|Lightning Damage|Chaos Damage|Elemental Damage|Critical Hit Chance|Attacks per Second|Weapon Range|Reload Time|Spirit|Waystone Tier|Area Level|Monster Pack Size|Item Rarity|Waystone Drop Chance|Charm Slots|Charges|Lasts)\s*:/i.test(t);
const normalizePropLine = t => t.replace(/^Evasion\s*:/i, 'Evasion Rating:').replace(/^Block Chance\s*:/i, 'Chance to Block:');

function parseUniversalRowDom(row) {
  const mid = qs(row, '.middle') || row;
  const rawEntries = collectVisualLines(mid);
  if (!rawEntries.length) return null;

  let rarity = '';
  for (const el of [row, mid, ...qa(mid, '[class]')].slice(0, 40)) {
    const c = (typeof el.className === 'string' ? el.className : '').toLowerCase();
    if (/\bunique\b|uniquepopup|rarity-unique|frame-3/.test(c)) { rarity = 'Unique'; break; }
    if (/\brare\b|rarepopup|rarity-rare|frame-2/.test(c)) { rarity = 'Rare'; break; }
    if (/\bmagic\b|magicpopup|rarity-magic|frame-1/.test(c)) { rarity = 'Magic'; break; }
    if (/\bnormal\b|normalpopup|rarity-normal|frame-0/.test(c)) { rarity = 'Normal'; break; }
  }

  const hdr = [], props = [], reqs = [], groups = [[], [], [], [], [], [], []];
  let cls = '', ilvl = '', corr = false, doubleCorr = false, sanctified = false, unid = false, mirrored = false, inBody = false;

  for (const ent of rawEntries) {
    const t = ent.text, c = ent.cls || '';
    if (/^(?:Sum\s*:|~(?:b\/o|price)\b|(?:Exact|Asking) Price|(?:(?:Physical|Elemental|Total)\s+)?DPS\s*:?\s*\d)/i.test(t)) break;
    if (/^\+?\d+%?\s+total\s+(?:to\s+|maximum\s+)/i.test(t) || /^[PS]\d{1,2}$/.test(t)) continue;
    if (/^Item Level\s*:/i.test(t)) { ilvl = t; inBody = true; continue; }
    if (/^Requires\b/i.test(t)) { inBody = true; reqs.push(...extractReqLines(t)); continue; }
    if (isPropLineText(t)) { inBody = true; props.push(normalizePropLine(t)); continue; }
    if (/^Unidentified$/i.test(t)) { unid = true; inBody = true; continue; }
    if (/^Twice\s+Corrupted$/i.test(t)) { doubleCorr = true; corr = true; inBody = true; continue; }
    if (/^Corrupted$/i.test(t)) { corr = true; inBody = true; continue; }
    if (/^Sanctified$/i.test(t)) { sanctified = true; inBody = true; continue; }
    if (/^Mirrored$/i.test(t)) { mirrored = true; inBody = true; continue; }
    if (!inBody) {
      const exactCls = mapExactClass(t);
      if (exactCls && hdr.length >= 1) { cls = exactCls; inBody = true; continue; }
      if (hdr.length < 2 && !/^[+-]?\d/.test(t) && !/^(?:Adds|Gain|Grants|Causes|Leeches|Leech|Bonded|Allocates)\b/i.test(t)) { hdr.push(t); continue; }
      inBody = true;
    }
    if (c.includes('enchant')) groups[0].push(t + ' (enchant)');
    else if (c.includes('rune') || /^Bonded\s*:/i.test(t)) groups[1].push(t + ' (rune)');
    else if (c.includes('implicit') || /^Grants Skill\s*:/i.test(t)) groups[2].push(t + ' (implicit)');
    else if (c.includes('fractur')) groups[3].push(t + ' (fractured)');
    else if (c.includes('desecrat')) groups[5].push(t + ' (desecrated)');
    else if (c.includes('craft')) groups[6].push(t + ' (crafted)');
    else groups[4].push(t);
  }

  const name = hdr[0] || '', base = hdr[1] || hdr[0] || '';
  if (!name && !base) return null;
  if (!cls) cls = mapClass(base);
  if (!rarity) rarity = hdr.length >= 2 ? 'Rare' : (groups[4].length || groups[2].length) ? 'Magic' : 'Normal';
  return {
    name, base,
    rawText: buildItemText({ cls, rarity, name, base, props, reqs, socks: countDomRuneSockets(row), ilvl, groups, unid, doubleCorr, corr, sanctified, mirrored })
  };
}

function collectDomDebug() {
  const counts = {};
  for (const s of ['.resultset', '.results', '.row', '[data-id]', '.resultset .row[data-id]', '.middle', '.itemPopupContainer', '.itemHeader', '.explicitMod', '.lc', '.price', '.direct-btn']) {
    counts[s] = qa(document, s).length;
  }
  const firstRow = qs(document, '.resultset .row[data-id]');
  const sampleHtml = firstRow ? (qs(firstRow, '.middle') || firstRow).innerHTML.slice(0, 600) : '';
  return JSON.stringify({ url: location.pathname, counts, sampleHtml }, null, 2);
}

function extractRows() {
  const out = [];
  for (const row of discoverCandidateRows()) {
    let id = row.getAttribute('data-id') || qs(row, '[data-id]')?.getAttribute('data-id') || row.dataset.pob2rId || '';
    const vueRec = getVueItemRecord(row);
    if (!id && vueRec?.id) id = String(vueRec.id);
    if (!id) { id = 'p2r_' + (++synthIdx); window.__pob2rSynthIdx = synthIdx; row.dataset.pob2rId = id; }
    let name = '', base = '', rawText = '';
    if (vueRec?.item) {
      name = (vueRec.item.name || vueRec.item.typeLine || vueRec.item.baseType || '').trim();
      base = (vueRec.item.baseType || vueRec.item.typeLine || name).trim();
      rawText = rawTextFromVueItem(vueRec.item);
    }
    if (!rawText) {
      const popup = qs(row, '.itemPopupContainer') || qs(row, '.middle') || row;
      const hdr = qs(popup, '.itemHeader') || qs(row, '.itemHeader');
      if (hdr) {
        const body = qs(popup, '.content') || qs(row, '.itemBoxContent') || popup;
        const cb = ((popup.className || '') + ' ' + (hdr.className || '') + ' ' + (row.className || '')).toLowerCase();
        const rarity = cb.includes('unique') ? 'Unique' : cb.includes('magic') ? 'Magic' : cb.includes('normal') ? 'Normal' : 'Rare';
        const nameEls = [...new Set([...qa(hdr, '.itemName,.typeLine,.name')].map(e => normSpace(e.textContent)).filter(Boolean))];
        name = nameEls[0] || ''; base = nameEls[1] || nameEls[0] || '';
        if (name || base) {
          const allProps = [...qa(body, '.property')].map(e => normSpace(e.textContent)).filter(Boolean);
          let cls = '';
          const props = [];
          for (const p of allProps) {
            if (p.includes(':')) props.push(normalizePropLine(p));
            else if (!cls) cls = mapClass(p);
          }
          if (!cls) cls = mapClass(base);
          const reqEl = qs(body, '.requirements') || qs(row, '.requirements');
          const ilvlEl = qs(body, '.itemLevel') || qs(row, '.itemLevel');
          const groups = MOD_KEYS.map(([, sel, suf]) => {
            const ms = [];
            for (const el of qa(body, sel)) for (const m of cleanModLines(el)) {
              if (/^(?:(?:twice\s+)?corrupted|sanctified|mirrored|unidentified)$/i.test(m)) continue;
              ms.push(suf ? m + ' ' + suf : m);
            }
            return ms;
          });
          rawText = buildItemText({
            cls, rarity, name, base, props,
            reqs: reqEl ? extractReqLines(normSpace(reqEl.textContent)) : [],
            socks: countDomRuneSockets(row),
            ilvl: ilvlEl ? normSpace(ilvlEl.textContent) : '',
            groups,
            unid: Boolean(qs(body, '.unidentified') || qs(row, '.unidentified')),
            doubleCorr: [...qa(body, '.corrupted,.unmet,.property,.lc')].some(e => /^twice\s+corrupted$/i.test((e.textContent || '').trim())),
            corr: [...qa(body, '.corrupted,.unmet')].some(e => /^(?:twice\s+)?corrupted$/i.test((e.textContent || '').trim())),
            sanctified: Boolean(qs(body, '.sanctified') || qs(row, '.sanctified'))
              || [...qa(body, '.unmet,.property,.lc,.explicitMod')].some(e => /^sanctified$/i.test((e.textContent || '').trim())),
            mirrored: Boolean(qs(body, '.mirrored') || qs(row, '.mirrored'))
              || [...qa(body, '.unmet,.property,.lc')].some(e => /^mirrored$/i.test((e.textContent || '').trim()))
          });
        }
      }
    }
    if (!rawText) {
      const uni = parseUniversalRowDom(row);
      if (uni) { name = uni.name; base = uni.base; rawText = uni.rawText; }
    }
    if (!rawText) continue;
    let priceText = '';
    if (vueRec?.listing?.price && vueRec.listing.price.amount != null && vueRec.listing.price.currency) {
      priceText = `${vueRec.listing.price.amount} ${vueRec.listing.price.currency}`.trim();
    }
    if (!priceText) priceText = extractPrice(row);
    const seller = normSpace(qs(row, '.profile-link')?.textContent) || String(vueRec?.listing?.account?.name || '').trim();
    const ageM = normSpace(qs(row, '.info')?.textContent || row.textContent).match(/listed\s+[^|\n]{2,32}/i);
    const hasInstant = Boolean(
      vueRec?.listing?.method === 'securable'
      || vueRec?.listing?.method === 'instant'
      || vueRec?.listing?.instant_buyout
      || Number(vueRec?.listing?.fee || 0) > 0
    ) || /instant\s+buyout|travel\s+to\s+hideout|\bfee:\s*[1-9]/i.test(row.textContent || '');
    const domStatus = normSpace(qs(row, '.status')?.textContent);
    const vueOnline = vueRec?.listing?.account?.online;
    let statusTxt;
    if (hasInstant) {
      statusTxt = 'Instant Buyout';
    } else if (vueOnline === null || vueOnline === false) {
      statusTxt = 'Offline';
    } else if (vueOnline && typeof vueOnline === 'object') {
      const vs = String(vueOnline.status || '').toLowerCase();
      statusTxt = vs === 'afk' ? 'AFK' : vs === 'dnd' ? 'DND' : (domStatus || 'Online');
    } else {
      statusTxt = domStatus || 'Online';
    }
    rowMap.set(id, { row, raw_text: rawText });
    out.push({ id, name, base, price_text: priceText, seller, age_text: ageM ? ageM[0].trim() : '', online_status: statusTxt, raw_text: rawText });
  }
  return out;
}

let drawer = document.getElementById(DID);
if (!drawer) {
  drawer = document.createElement('div');
  drawer.id = DID;
  document.body.appendChild(drawer);
}

const rawSavedDiv = lsGet('pob2r_div_rate');
const savedDiv = rawSavedDiv ? posNum(rawSavedDiv) : 0;
const state = {
  focus: lsGet('pob2r_focus') || 'auto',
  sort: lsGet('pob2r_sort') || 'overall',
  freshOnly: false,
  q20: lsGet('pob2r_q20') === '1',
  hasCustomDivRate: savedDiv > 0,
  divRate: savedDiv || DEFAULT_DIV_RATE,
  serverDivRate: DEFAULT_DIV_RATE,
  buildRev: null,
  autoWatch: false,
  observer: null,
  watchTimer: null,
  divTimer: null,
  reqSeq: 0,
  aborter: null,
  deltaAborter: null,
  fetchingFull: false,
  fetchingDelta: false,
  evaluatedById: new Map(),
  availableSkills: new Set(),
  meta: { build_name: '', character_class: '', level: 0, main_skill: '', elapsed_ms: 0, bookmarklet_version: BOOKMARKLET_VER },
  renderedItems: [],
  shellBuilt: false
};

const clearEval = () => { state.evaluatedById.clear(); state.availableSkills.clear(); };

function stopAutoWatch() {
  state.autoWatch = false;
  if (state.watchTimer) { clearTimeout(state.watchTimer); state.watchTimer = null; }
  if (state.observer) { state.observer.disconnect(); state.observer = null; }
  if (state.deltaAborter) { try { state.deltaAborter.abort(); } catch (_) {} state.deltaAborter = null; }
  state.fetchingDelta = false;
}

function cleanup() {
  state.reqSeq++;
  stopAutoWatch();
  if (state.divTimer) { clearTimeout(state.divTimer); state.divTimer = null; }
  if (state.aborter) { try { state.aborter.abort(); } catch (_) {} state.aborter = null; }
  state.fetchingFull = false;
}
window.__pob2rCleanup = cleanup;

function getRowEl(id) {
  const e = rowMap.get(id);
  if (e?.row?.isConnected) return e.row;
  const escId = CSS.escape(id);
  return qs(document, `[data-id="${escId}"],[data-pob2r-id="${escId}"]`);
}

function pruneStaleRows() {
  let pruned = false;
  for (const [id, e] of [...rowMap.entries()]) {
    if (!e?.row?.isConnected) {
      rowMap.delete(id);
      if (state.evaluatedById.delete(id)) pruned = true;
    }
  }
  for (const id of [...state.evaluatedById.keys()]) {
    if (!rowMap.get(id)?.row?.isConnected) {
      state.evaluatedById.delete(id);
      pruned = true;
    }
  }
  return pruned;
}

function scoreSlotOption(opt, raw, focusLow, sort, divRate) {
  const p = opt.base_score_parts || raw.base_score_parts || {};
  let focusLabel = p.main_label || state.meta.main_skill || raw.focus_label || 'Main';
  let dpsOld = +(p.main_dps_old ?? raw.dps_old ?? 0);
  let dpsNew = +(p.main_dps_new ?? raw.dps_new ?? 0);
  let dpsPct = +(p.main_dps_pct ?? raw.dps_pct ?? 0);

  if (focusLow === 'combo') {
    focusLabel = 'Combo';
    if (p.combo_dps_old !== undefined) {
      dpsOld = +p.combo_dps_old; dpsNew = +p.combo_dps_new; dpsPct = +p.combo_dps_pct;
    }
  } else if (focusLow !== 'auto' && focusLow !== 'ehp') {
    const sk = opt.skills || raw.skills || [];
    const found = sk.find(s => (s.name || '').toLowerCase() === focusLow) || sk.find(s => (s.name || '').toLowerCase().includes(focusLow));
    if (found) {
      focusLabel = found.name; dpsOld = +(found.dps_old || 0); dpsNew = +(found.dps_new || 0); dpsPct = +(found.dps_pct || 0);
    }
  }

  let unusable = !raw.ok || Boolean(p.unusable);
  if (raw.ok && unusable && focusLow !== 'auto' && focusLow !== 'ehp' && !p.hard_equip_blocked && dpsNew > 0 && dpsPct >= 0) {
    unusable = false;
  }

  const ehpPct = +(p.ehp_pct ?? raw.ehp_pct ?? 0);
  const ehpInf = Boolean(p.ehp_inf ?? raw.ehp_inf);
  const maxHitPct = +(p.max_hit_pct ?? raw.max_hit_pct ?? 0);
  const resB = +(p.res_bonus || 0), qolB = +(p.qol_bonus || 0), guideB = +(p.guide_bonus || 0);
  const freshB = +(p.fresh_bonus || 0), blkPen = +(p.blocker_penalty || 0);
  const w = p.weights || {};
  let ps = unusable ? -1000
    : (focusLow === 'ehp' || sort === 'ehp')
      ? ehpPct * 1.6 + maxHitPct * 1.1 + dpsPct * 0.4 + resB + qolB + guideB - blkPen
      : dpsPct * (+(w.dps || 1.2)) + ehpPct * (+(w.ehp || 0.95)) + maxHitPct * (+(w.max_hit || 0.65)) + resB + qolB + guideB - blkPen;
  if (!Number.isFinite(ps)) ps = 0;
  const score = r1(ps);

  const effPriceEx = (p.price_raw_divines != null && +p.price_raw_divines > 0)
    ? Math.round(+p.price_raw_divines * divRate * 100) / 100
    : (p.price_exalt ?? raw.price_exalt);
  const hasPrice = effPriceEx != null && posNum(effPriceEx) > 0;
  const valueScore = (unusable || !hasPrice) ? -1000
    : (score > 0 ? r2(score / Math.pow(Math.max(0.5, +effPriceEx), 0.65)) : score);
  const lifeDiff = +(opt.life_diff ?? raw.life_diff ?? 0);

  let tk, skey;
  if (sort === 'dps') { tk = dpsPct * 10 + score * 0.05; skey = tk + freshB * 0.05; }
  else if (sort === 'value') { tk = valueScore; skey = tk + freshB * 0.05; }
  else if (sort === 'ehp') { tk = (ehpInf ? 500 : ehpPct) * 2 + maxHitPct + lifeDiff * 0.15; skey = tk + freshB * 0.1; }
  else { tk = score; skey = tk + freshB * 0.2; }

  const bd = opt.decision || raw.decision;
  return {
    slot: opt.slot || raw.slot,
    decision: unusable ? 'unusable' : (bd === 'unusable' ? 'analyze' : bd),
    verdict: opt.verdict || raw.verdict,
    life_diff: lifeDiff,
    res_summary: opt.res_summary ?? raw.res_summary,
    guide_pct: opt.guide_pct ?? raw.guide_pct,
    highlights: opt.highlights || raw.highlights || [],
    blockers: opt.blockers || raw.blockers || [],
    skills: opt.skills || raw.skills || [],
    base_score_parts: p,
    score, value_score: valueScore, price_exalt: effPriceEx, focus_label: focusLabel,
    dps_old: r1(dpsOld), dps_new: r1(dpsNew), dps_pct: r1(dpsPct),
    ehp_pct: r1(ehpPct), ehp_inf: ehpInf, max_hit_pct: r1(maxHitPct),
    _usable: Boolean(raw.ok) && !unusable, _tierKey: tk, _sortKey: skey
  };
}

function computeRankedItems() {
  const out = [], focusLow = (state.focus || 'auto').toLowerCase(), sort = state.sort || 'overall';
  const divRate = posNum(state.divRate) || DEFAULT_DIV_RATE;

  for (const raw of state.evaluatedById.values()) {
    const p0 = raw.base_score_parts || {};
    const freshness = safeFresh(p0.freshness || raw.freshness);
    const ageHours = p0.age_hours ?? raw.age_hours;
    if (state.freshOnly && (freshness === 'AFK' || freshness === 'DND' || freshness === 'OFFLINE' || (ageHours != null && ageHours > 24.5 && freshness !== 'INSTANT'))) continue;

    const cands = (Array.isArray(raw.slot_options) && raw.slot_options.length > 1) ? raw.slot_options : [raw];
    let best = null;
    for (const opt of cands) {
      const sc = scoreSlotOption(opt, raw, focusLow, sort, divRate);
      if (!best || (sc._usable !== best._usable ? sc._usable : sc._tierKey !== best._tierKey ? sc._tierKey > best._tierKey : sc.score > best.score)) best = sc;
    }
    out.push({ ...raw, ...best, rank: 0, tier: 'SKIP', freshness, age_hours: ageHours });
  }

  out.sort((a, b) => (a._usable !== b._usable ? (a._usable ? -1 : 1) : b._sortKey !== a._sortKey ? b._sortKey - a._sortKey : b.score - a.score));
  const minViable = sort === 'dps' ? -15 : sort === 'ehp' ? -10 : -5;
  for (let i = 0; i < out.length; i++) { out[i].rank = i + 1; out[i].tier = 'SKIP'; }

  // Pure-power tiering (excludes fresh_bonus so AFK BiS items keep GOD/S tier)
  const viable = out
    .filter(it => it._usable && it._tierKey > minViable)
    .sort((a, b) => (b._tierKey !== a._tierKey ? b._tierKey - a._tierKey : b.score !== a.score ? b.score - a.score : a.rank - b.rank));
  const vc = viable.length;
  const topKey = vc ? viable[0]._tierKey : -Infinity;
  let ruKey = null;
  if (topKey > 0) {
    for (let i = 1; i < vc; i++) if (viable[i]._tierKey < topKey * 0.95) { ruKey = viable[i]._tierKey; break; }
  }
  if (ruKey == null && vc > 1) ruKey = viable[1]._tierKey;

  const sCap = Math.min(5, Math.max(1, Math.ceil(vc * 0.16)));
  const aCap = sCap + Math.min(10, Math.max(1, Math.ceil(vc * 0.25)));
  const bCap = aCap + Math.min(18, Math.max(1, Math.ceil(vc * 0.35)));
  const sBand = (topKey > 0 && topKey < 1)
    ? Math.max(topKey * 0.25, 0.01)
    : Math.max(Math.abs(Number.isFinite(topKey) ? topKey : 0) * 0.20, 10);
  const sFloor = topKey <= 0 ? Infinity : (topKey < 1 ? Math.max(topKey - sBand, topKey * 0.5) : Math.max(topKey - sBand, 1));

  const isGod = (it, pi, k) => {
    if (pi > 2 || +(it.base_score_parts?.blocker_penalty || 0) > 0 || it.score <= 0 || k <= 0) return false;
    if (pi === 2 && k < topKey * 0.95) return false;
    const strong = sort === 'dps' ? it.dps_pct >= 20
      : sort === 'ehp' ? (it.ehp_inf || it.ehp_pct >= 22)
      : (it.score >= 35 || it.dps_pct >= 20 || it.ehp_pct >= 20 || it.ehp_inf || (it.dps_pct >= 12 && it.ehp_pct >= 10));
    if (!strong) return false;
    const outlier = ruKey != null && (ruKey > 0 ? (k >= ruKey * 1.25 && k - ruKey >= 10) : (k >= 35 && k - ruKey >= 15));
    const massive = sort === 'dps' ? it.dps_pct >= 35
      : sort === 'ehp' ? (it.ehp_inf || it.ehp_pct >= 30)
      : (it.score >= 55 || it.ehp_inf || it.dps_pct >= 35 || it.ehp_pct >= 30 || (it.dps_pct >= 25 && it.ehp_pct >= 12));
    return outlier || massive;
  };

  for (let i = 0; i < vc; i++) {
    const it = viable[i], pi = i + 1;
    it.tier = isGod(it, pi, it._tierKey) ? 'GOD'
      : (pi <= sCap && it._tierKey >= sFloor) ? 'S'
      : (pi <= aCap && it._tierKey >= 0) ? 'A'
      : pi <= bCap ? 'B' : 'C';
  }
  return out;
}

function stampInlineBadges(items) {
  stamping = true;
  try {
    qa(document, '.p2r-inline-badge').forEach(n => n.remove());
    for (const it of items) {
      const row = getRowEl(it.id);
      if (!row) continue;
      const tier = safeTier(it.tier), fresh = safeFresh(it.freshness);
      const b = document.createElement('div');
      b.className = 'p2r-inline-badge t-' + tier;
      const ehpStr = it.ehp_inf ? '∞ EHP' : fmtPct(it.ehp_pct) + ' EHP';
      b.innerHTML = `<span class="p2r-tier t-${tier}">${tier === 'GOD' ? '★ GOD' : tier} #${+it.rank}</span><span>${esc(it.focus_label)}: <b class="${it.dps_pct >= 0 ? 'p2r-pos' : 'p2r-neg'}">${fmtPct(it.dps_pct)}</b></span><span>EHP: <b class="${it.ehp_pct >= 0 ? 'p2r-pos' : 'p2r-neg'}">${ehpStr}</b></span>${it.res_summary ? '<span class="p2r-res">' + esc(it.res_summary) + '</span>' : ''}<span class="p2r-fresh ${fresh}">${esc(fresh)}</span>`;
      (qs(row, '.right .btns') || qs(row, '.right') || qs(row, '.btns') || row).prepend(b);
    }
  } finally {
    if (state.observer) state.observer.takeRecords();
    stamping = false;
  }
}

function syncFocusOptions() {
  const sel = qs(drawer, '#p2r-focus');
  if (!sel) return;
  if (state.focus !== 'auto' && state.focus !== 'combo' && state.focus !== 'ehp' && !state.availableSkills.has(state.focus)) {
    state.focus = 'auto';
    lsSet('pob2r_focus', 'auto');
  }
  const opts = [`<option value="auto"${state.focus === 'auto' ? ' selected' : ''}>Focus: Main (${esc(state.meta.main_skill || 'Auto')})</option>`];
  for (const s of [...state.availableSkills].sort((a, b) => a.localeCompare(b))) {
    opts.push(`<option value="${esc(s)}"${state.focus === s ? ' selected' : ''}>Skill: ${esc(s)}</option>`);
  }
  opts.push(`<option value="combo"${state.focus === 'combo' ? ' selected' : ''}>Focus: Combo Total DPS</option>`);
  opts.push(`<option value="ehp"${state.focus === 'ehp' ? ' selected' : ''}>Focus: Tank / EHP</option>`);
  sel.innerHTML = opts.join('');
}

function syncControlStates() {
  qa(drawer, '.p2r-pill[data-s]').forEach(b => b.classList.toggle('on', b.dataset.s === state.sort));
  qs(drawer, '#p2r-fresh')?.classList.toggle('on', state.freshOnly);
  qs(drawer, '#p2r-q20')?.classList.toggle('q20-on', state.q20);
  qs(drawer, '#p2r-auto')?.classList.toggle('auto-on', state.autoWatch);
  const banner = qs(drawer, '#p2r-banner');
  if (banner) {
    if (+(state.meta.bookmarklet_version || 0) > BOOKMARKLET_VER) {
      banner.innerHTML = `Update available → open <a href="${esc(API)}/" target="_blank" rel="noopener">${esc(API)}/</a> to refresh bookmarklet`;
      banner.classList.add('show');
    } else banner.classList.remove('show');
  }
}

function ensureShell() {
  if (state.shellBuilt && qs(drawer, '#p2r-list')) return;
  drawer.innerHTML = `
<div class="p2r-hdr"><span class="p2r-title">⚡ PoB 2 Tier List</span><button class="p2r-btn" id="p2r-rescan">↻ Re-scan</button><button class="p2r-btn" id="p2r-close">×</button></div>
<div class="p2r-banner" id="p2r-banner"></div>
<div class="p2r-bar">
  <select class="p2r-sel" id="p2r-focus"></select>
  <button class="p2r-pill" data-s="overall">Overall</button>
  <button class="p2r-pill" data-s="dps">DPS</button>
  <button class="p2r-pill" data-s="ehp">EHP</button>
  <button class="p2r-pill" data-s="value">Value/Ex</button>
  <button class="p2r-pill" id="p2r-fresh">≤24h</button>
  <button class="p2r-pill" id="p2r-q20" title="Normalize uncrafted Q0 gear as Q20 + Iron Runes">Q20+R</button>
  <button class="p2r-pill" id="p2r-auto" title="Auto-evaluate newly scrolled trade rows">Auto</button>
  <label class="p2r-div-wrap" title="Divine to Exalt rate for Value/Ex">1 Div=<input class="p2r-div-in" id="p2r-div-rate" type="number" min="1" max="10000" step="1" value="${esc(state.divRate)}" placeholder="${esc(r2(state.serverDivRate))}">Ex</label>
</div>
<div class="p2r-meta" id="p2r-meta"><span>Loading…</span><span></span></div>
<div class="p2r-list" id="p2r-list"></div>`;
  state.shellBuilt = true;

  qs(drawer, '#p2r-close').onclick = () => { cleanup(); drawer.remove(); qa(document, '.p2r-inline-badge').forEach(n => n.remove()); };
  qs(drawer, '#p2r-rescan').onclick = () => runFullRank();
  qs(drawer, '#p2r-focus').onchange = e => { state.focus = e.target.value; lsSet('pob2r_focus', state.focus); recomputeAndRender(); };
  qa(drawer, '.p2r-pill[data-s]').forEach(b => { b.onclick = () => { state.sort = b.dataset.s; lsSet('pob2r_sort', state.sort); recomputeAndRender(); }; });
  qs(drawer, '#p2r-fresh').onclick = () => { state.freshOnly = !state.freshOnly; recomputeAndRender(); };
  qs(drawer, '#p2r-q20').onclick = () => { state.q20 = !state.q20; lsSet('pob2r_q20', state.q20 ? '1' : '0'); syncControlStates(); runFullRank(); };
  qs(drawer, '#p2r-auto').onclick = () => { state.autoWatch ? stopAutoWatch() : startAutoWatch(); syncControlStates(); updateMetaLine(); };
  const divIn = qs(drawer, '#p2r-div-rate');
  divIn.oninput = () => {
    const raw = divIn.value.trim();
    if (!raw) {
      if (state.divTimer) { clearTimeout(state.divTimer); state.divTimer = null; }
      state.hasCustomDivRate = false;
      state.divRate = state.serverDivRate;
      lsDel('pob2r_div_rate');
      recomputeAndRender();
      return;
    }
    const v = posNum(raw);
    if (v > 0) {
      state.divRate = v;
      state.hasCustomDivRate = true;
      lsSet('pob2r_div_rate', String(v));
      if (state.divTimer) clearTimeout(state.divTimer);
      state.divTimer = setTimeout(() => { state.divTimer = null; recomputeAndRender(); }, 250);
    }
  };
  divIn.onblur = () => { if (!divIn.value.trim()) divIn.value = String(r2(state.divRate)); };
  qs(drawer, '#p2r-list').onclick = async e => {
    const jumpBtn = e.target.closest('.p2r-jump');
    if (jumpBtn) {
      const it = state.renderedItems[+jumpBtn.dataset.idx];
      const row = it && getRowEl(it.id);
      if (row) {
        row.scrollIntoView({ behavior: 'smooth', block: 'center' });
        row.classList.add('p2r-pulse');
        setTimeout(() => row.classList.remove('p2r-pulse'), 2200);
      }
      return;
    }
    const hudBtn = e.target.closest('.p2r-hud');
    if (hudBtn) {
      const it = state.renderedItems[+hudBtn.dataset.idx];
      const rawText = it && rowMap.get(it.id)?.raw_text;
      if (!rawText) { hudBtn.textContent = 'Err'; setTimeout(() => { hudBtn.textContent = 'HUD'; }, 1000); return; }
      hudBtn.textContent = '…';
      try {
        const r = await fetch(API + '/inspect', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ raw_text: rawText }) });
        const j = await r.json();
        hudBtn.textContent = (r.ok && j.ok) ? '✓' : 'Err';
      } catch (_) { hudBtn.textContent = 'Err'; }
      setTimeout(() => { hudBtn.textContent = 'HUD'; }, 1000);
    }
  };
}

function updateMetaLine(statusNote) {
  const metaEl = qs(drawer, '#p2r-meta');
  if (!metaEl) return;
  const tags = [];
  if (state.q20) tags.push('Q20+R');
  if (state.autoWatch) tags.push('Auto');
  const right = statusNote ? esc(statusNote)
    : `${state.renderedItems.length}/${state.evaluatedById.size} items · ${+(state.meta.elapsed_ms || 0)} ms${tags.length ? ' · ' + esc(tags.join('+')) : ''}`;
  metaEl.innerHTML = `<span>${esc(state.meta.build_name || 'Build')} · Lv ${+(state.meta.level || 0)} ${esc(state.meta.character_class || '')}</span><span>${right}</span>`;
}

function recomputeAndRender() {
  ensureShell();
  syncControlStates();
  const items = computeRankedItems();
  state.renderedItems = items;
  stampInlineBadges(items);
  updateMetaLine();

  const listEl = qs(drawer, '#p2r-list');
  if (!listEl) return;
  listEl.innerHTML = items.map((it, idx) => {
    const tier = safeTier(it.tier), fresh = safeFresh(it.freshness);
    const ehpStr = it.ehp_inf ? '∞' : fmtPct(it.ehp_pct);
    const hiHtml = it.highlights?.length ? '<div class="p2r-hi">' + it.highlights.map(esc).join(' · ') + '</div>' : '';
    const blkHtml = it.blockers?.length ? '<div class="p2r-blk">⚠ ' + it.blockers.map(esc).join(' · ') + '</div>' : '';
    const valTag = state.sort === 'value' && it.price_exalt != null ? `<span class="p2r-neu">Val ${(+it.value_score).toFixed(1)}</span>` : '';
    return `<div class="p2r-item t-${tier}">
<div class="p2r-top"><span class="p2r-tier t-${tier}">${tier === 'GOD' ? '★ GOD' : tier}</span><span class="p2r-rk">#${+it.rank}</span><span class="p2r-name" title="${esc(it.name)} · ${esc(it.base)}">${esc(it.name)}</span><span class="p2r-price">${esc(it.price_text || '')}</span></div>
<div class="p2r-stats">
  <span class="${it.dps_pct > 0.5 ? 'p2r-pos' : it.dps_pct < -0.5 ? 'p2r-neg' : 'p2r-neu'}">${esc(it.focus_label)} ${fmtPct(it.dps_pct)} (${+it.dps_old}→${+it.dps_new})</span>
  <span class="${it.ehp_pct > 0.5 ? 'p2r-pos' : it.ehp_pct < -0.5 ? 'p2r-neg' : 'p2r-neu'}">EHP ${ehpStr}</span>
  ${valTag}${it.armour_item > 0 ? '<span class="p2r-neu">Arm ' + (+it.armour_item) + '</span>' : ''}${it.life_diff ? '<span class="' + (it.life_diff > 0 ? 'p2r-pos' : 'p2r-neg') + '">Life ' + (it.life_diff > 0 ? '+' : '') + (+it.life_diff) + '</span>' : ''}
</div>
${it.res_summary ? '<div class="p2r-hi p2r-res">' + esc(it.res_summary) + '</div>' : ''}${hiHtml}${blkHtml}
<div class="p2r-sub"><span class="p2r-fresh ${fresh}">${esc(fresh)}</span><span class="p2r-elip">${esc(it.seller)}${it.age_text ? ' · ' + esc(it.age_text) : ''}</span><button class="p2r-btn p2r-jump" data-idx="${idx}">↓ Jump</button><button class="p2r-btn p2r-hud" data-idx="${idx}">HUD</button></div>
</div>`;
  }).join('') || '<div class="p2r-msg">No matching items (try unchecking ≤24h).</div>';
}

function ingestServerResponse(data, replaceAll, totalElapsedMs) {
  if (replaceAll) clearEval();
  if (data.build_name) state.meta.build_name = data.build_name;
  if (data.character_class) state.meta.character_class = data.character_class;
  if (+(data.level || 0) > 0) state.meta.level = +data.level;
  if (data.main_skill) state.meta.main_skill = data.main_skill;
  if (totalElapsedMs != null) state.meta.elapsed_ms = Math.round(totalElapsedMs);
  else if (data.elapsed_ms != null) state.meta.elapsed_ms = data.elapsed_ms;
  if (data.bookmarklet_version != null) state.meta.bookmarklet_version = data.bookmarklet_version;
  const srvDiv = posNum(data.live_divine_exalt_rate) || (!state.hasCustomDivRate ? posNum(data.divine_exalt_rate) : 0);
  if (srvDiv > 0) {
    state.serverDivRate = srvDiv;
    const divIn = qs(drawer, '#p2r-div-rate');
    if (divIn) {
      divIn.placeholder = String(r2(srvDiv));
      if (!state.hasCustomDivRate && document.activeElement !== divIn) divIn.value = String(r2(srvDiv));
    }
    if (!state.hasCustomDivRate) state.divRate = srvDiv;
  }
  for (const s of data.available_skills || []) if (s) state.availableSkills.add(s);
  for (const it of data.items || []) if (it?.id) state.evaluatedById.set(it.id, it);
  syncFocusOptions();
  recomputeAndRender();
}

async function sendRankBatches(items, seq, replaceFirst, isAuto) {
  let elapsedSum = 0;
  for (let off = 0; off < items.length; off += BATCH_SIZE) {
    if (seq !== state.reqSeq || (isAuto && !state.autoWatch)) return false;
    const chunk = items.slice(off, off + BATCH_SIZE);
    const done = Math.min(off + chunk.length, items.length);
    updateMetaLine(isAuto
      ? (items.length > BATCH_SIZE ? `+${done}/${items.length} new…` : `+${items.length} new…`)
      : `Evaluating ${items.length > BATCH_SIZE ? done + '/' : ''}${items.length} listings${state.q20 ? ' (Q20+R)' : ''}…`);
    const payload = { client_id: CLIENT_ID, focus_skill: state.focus, sort_by: state.sort, fresh_only: false, normalize_q20: state.q20, items: chunk };
    if (state.hasCustomDivRate) payload.divine_exalt_rate = state.divRate;
    const sig = isAuto ? state.deltaAborter?.signal : state.aborter?.signal;
    const r = await fetch(API + '/rank', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      signal: sig,
      body: JSON.stringify(payload)
    });
    let data = null;
    try { data = await r.json(); } catch (_) {}
    if (seq !== state.reqSeq || (isAuto && !state.autoWatch)) return false;
    if (data?.cancelled) {
      if (data.reason === 'build_changed') { clearEval(); state.buildRev = null; return 'build_changed'; }
      updateMetaLine('Cancelled — click ↻ Re-scan');
      return false;
    }
    if (!r.ok || !data?.ok) {
      const err = new Error(data?.error || ('HTTP ' + r.status));
      err.httpStatus = r.status;
      throw err;
    }
    const rev = data.build_rev || null;
    if (replaceFirst && off === 0) state.buildRev = rev;
    else if (rev && state.buildRev && rev !== state.buildRev) { clearEval(); state.buildRev = rev; return 'build_changed'; }
    else if (rev && !state.buildRev) state.buildRev = rev;
    elapsedSum += +(data.elapsed_ms || 0);
    ingestServerResponse(data, replaceFirst && off === 0, elapsedSum);
  }
  return true;
}

async function runFullRank(reRankAttempt = 0) {
  const seq = ++state.reqSeq;
  if (state.aborter) { try { state.aborter.abort(); } catch (_) {} }
  if (state.deltaAborter) { try { state.deltaAborter.abort(); } catch (_) {} state.deltaAborter = null; }
  state.aborter = new AbortController();
  state.fetchingFull = true;
  state.fetchingDelta = false;
  ensureShell();
  syncControlStates();
  pruneStaleRows();
  const items = extractRows();
  if (!items.length) {
    state.fetchingFull = false;
    updateMetaLine('No trade rows found — run a search first');
    const listEl = qs(drawer, '#p2r-list');
    if (listEl) {
      listEl.innerHTML = `<div class="p2r-msg">No trade rows found — make sure results are visible on the page, then click <b>↻ Re-scan</b>.<div style="margin-top:10px;display:flex;gap:8px;align-items:center"><button class="p2r-btn" id="p2r-copy-dbg">Copy DOM Debug</button><span id="p2r-dbg-msg" class="p2r-pos"></span></div></div>`;
      const dbgBtn = qs(listEl, '#p2r-copy-dbg');
      if (dbgBtn) dbgBtn.onclick = async () => {
        const dbg = collectDomDebug(), msg = qs(listEl, '#p2r-dbg-msg');
        try { await navigator.clipboard.writeText(dbg); if (msg) msg.textContent = '✓ Copied DOM snapshot!'; }
        catch (_) { if (msg) msg.textContent = 'Logged to console'; console.log('PoB2 Trade DOM Debug:', dbg); }
      };
    }
    return;
  }
  let res = false;
  try {
    res = await sendRankBatches(items, seq, true, false);
  } catch (e) {
    if (e?.name === 'AbortError') return;
    if (e?.httpStatus) {
      ensureShell();
      updateMetaLine('Server error (HTTP ' + e.httpStatus + ')');
      const listEl = qs(drawer, '#p2r-list');
      if (listEl) {
        listEl.innerHTML = `<div class="p2r-err">Server error (HTTP ${+e.httpStatus}): ${esc(e.message || 'Request failed')}<div style="margin-top:10px"><button class="p2r-btn" id="p2r-err-rescan">↻ Re-scan</button></div></div>`;
        const rb = qs(listEl, '#p2r-err-rescan');
        if (rb) rb.onclick = () => runFullRank();
      }
    } else {
      stopAutoWatch();
      state.shellBuilt = false;
      drawer.innerHTML = `<div class="p2r-hdr"><span class="p2r-title">⚡ PoB 2 Trade Ranker</span><button class="p2r-btn" id="p2r-rescan">↻ Re-scan</button><button class="p2r-btn" id="p2r-close">×</button></div><div class="p2r-err">Could not reach local PoB 2 daemon at ${esc(API)}.<br><br>Error: ${esc(e?.message || e)}<br><br>Check <code>systemctl --user status poe2-pob-overlay.service</code>.</div>`;
      qs(drawer, '#p2r-close').onclick = () => { cleanup(); drawer.remove(); };
      qs(drawer, '#p2r-rescan').onclick = () => runFullRank();
    }
  } finally {
    if (seq === state.reqSeq) state.fetchingFull = false;
  }
  if (res === 'build_changed' && seq === state.reqSeq) {
    if (reRankAttempt < 2) {
      updateMetaLine('Build changed — re-ranking…');
      return runFullRank(reRankAttempt + 1);
    }
    updateMetaLine('Build changed — click ↻ Re-scan');
  }
}

async function scanNewRows() {
  if (!state.autoWatch) return;
  if (state.fetchingFull || state.fetchingDelta) { state.watchTimer = setTimeout(scanNewRows, 450); return; }
  const pruned = pruneStaleRows();
  const delta = extractRows().filter(it => !state.evaluatedById.has(it.id));
  if (!delta.length) { if (pruned) recomputeAndRender(); return; }
  const seq = state.reqSeq;
  if (state.deltaAborter) { try { state.deltaAborter.abort(); } catch (_) {} }
  const aborter = new AbortController();
  state.deltaAborter = aborter;
  state.fetchingDelta = true;
  let res = false;
  try {
    res = await sendRankBatches(delta, seq, false, true);
  } catch (e) {
    if (e?.name !== 'AbortError') updateMetaLine(e?.httpStatus ? ('Auto-scan HTTP ' + e.httpStatus) : 'Auto-scan error');
  } finally {
    if (state.deltaAborter === aborter) {
      state.deltaAborter = null;
      state.fetchingDelta = false;
    }
  }
  if (res === 'build_changed' && state.autoWatch && seq === state.reqSeq) {
    clearEval();
    updateMetaLine('Build changed — re-ranking…');
    runFullRank();
  }
}

function startAutoWatch() {
  stopAutoWatch();
  state.autoWatch = true;
  const root = qs(document, '#trade,.trade-app') || document.body;
  state.observer = new MutationObserver(muts => {
    if (!state.autoWatch || stamping) return;
    const relevant = muts.some(m =>
      !isInsideDrawer(m.target)
      && [...m.addedNodes, ...m.removedNodes].some(isRelevantMutationNode)
    );
    if (!relevant) return;
    if (state.watchTimer) clearTimeout(state.watchTimer);
    state.watchTimer = setTimeout(scanNewRows, 450);
  });
  state.observer.observe(root, { childList: true, subtree: true });
  scanNewRows();
}

runFullRank();
})();
