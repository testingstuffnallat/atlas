#!/usr/bin/env python3
"""Names-only inventory of a Unity game install.

Writes file names/sizes, Addressables internal IDs, optional AssetStudio
asset-list names, and .NET metadata names (assemblies, types, fields,
methods, properties, events, references). It never copies game files,
asset contents, serialized values, method bodies or decompiled source.
"""
import argparse, base64, hashlib, json, os, struct, subprocess, sys, tempfile, zipfile
from pathlib import Path
import xml.etree.ElementTree as ET

# ---------- file tree ----------
def _rel(root,path):
    # Inventory paths are always POSIX-style so inventories taken on
    # Windows and macOS/Linux compare equal (Windows str(Path) uses
    # backslashes, which also broke the tools tests there).
    return path.relative_to(root).as_posix()

def file_tree(root, hashes=False):
    rows=[]
    for base, dirs, files in os.walk(root):
        dirs.sort(); files.sort()
        # Never descend into symlinked dirs: names only, no surprises.
        dirs[:] = [d for d in dirs if not (Path(base)/d).is_symlink()]
        for name in files:
            p=Path(base)/name
            try: st=p.lstat()
            except OSError as e:
                rows.append({"path":_rel(root,p),"error":str(e)}); continue
            row={"path":_rel(root,p),"size":st.st_size}
            if hashes and p.is_file() and not p.is_symlink():
                h=hashlib.sha256()
                with p.open("rb") as f:
                    for chunk in iter(lambda:f.read(1024*1024),b""): h.update(chunk)
                row["sha256"]=h.hexdigest()
            rows.append(row)
    return sorted(rows,key=lambda r:r["path"])

# ---------- Addressables catalog (JSON or binary, names only) ----------
class _Reader:
    def __init__(self,data): self.data,self.pos=data,0
    def take(self,n):
        if n<0 or n>len(self.data)-self.pos: raise ValueError("truncated catalog")
        s=self.pos; self.pos+=n; return self.data[s:self.pos]
    def count(self,limit=2_000_000):
        v=struct.unpack("<i",self.take(4))[0]
        if not 0<=v<=limit: raise ValueError("invalid catalog length")
        return v
    def string(self):
        length=shift=0
        while True:
            b=self.take(1)[0]; length|=(b&127)<<shift; shift+=7
            if b<128: return self.take(length).decode("utf-8")
    def strings(self): return [self.string() for _ in range(self.count())]
    def blob(self): return self.take(self.count(128*1024*1024))
    def init(self): return [self.string() for _ in range(4)]

def catalog_names(path):
    data=Path(path).read_bytes()
    if data.lstrip(b"\xef\xbb\xbf \r\n\t").startswith(b"{"):
        c=json.loads(data.decode("utf-8-sig"))
        return {"locator":c.get("m_LocatorId"),"providers":c.get("m_ProviderIds",[]),
                "internal_ids":c.get("m_InternalIds",[])}
    r=_Reader(data); locator=r.string()
    if locator!="AddressablesMainContentCatalog": raise ValueError("unsupported catalog")
    r.init(); r.init()
    for _ in range(r.count(10000)): r.init()
    providers=r.strings(); ids=r.strings()
    return {"locator":locator,"providers":providers,"internal_ids":ids}

def find_catalogs(root):
    out=[]
    for p in sorted(root.rglob("catalog.*")):
        if p.is_file() and p.suffix.lower() in (".json",".bin",""):
            try: out.append({"path":_rel(root,p),**catalog_names(p)})
            except Exception as e: out.append({"path":_rel(root,p),"error":str(e)})
    return out

# ---------- .NET metadata (ECMA-335, names only) ----------
CODED={
 "TypeDefOrRef":([2,1,27],2),"HasConstant":([4,8,23],2),
 "HasCustomAttribute":([6,4,1,2,8,9,10,0,14,23,20,17,26,27,32,35,38,39,40,42,44,43],5),
 "HasFieldMarshal":([4,8],1),"HasDeclSecurity":([2,6,32],2),
 "MemberRefParent":([2,1,26,6,27],3),"HasSemantics":([20,23],1),
 "MethodDefOrRef":([6,10],1),"MemberForwarded":([4,6],1),
 "Implementation":([38,35,39],2),"CustomAttributeType":([None,None,6,10,None],3),
 "ResolutionScope":([0,26,35,1],2),"TypeOrMethodDef":([2,6],1)}
# column kinds: 2/4 fixed, s string, g guid, b blob, i<table>, c<coded>
SCHEMAS=[
"2 s g g g","cResolutionScope s s","4 s s cTypeDefOrRef i4 i6","i4","2 s b","i6","4 2 2 s b i8","i8","2 2 s",
"i2 cTypeDefOrRef","cMemberRefParent s b","2 cHasConstant b","cHasCustomAttribute cCustomAttributeType b",
"cHasFieldMarshal b","2 cHasDeclSecurity b","2 4 i2","4 i4","b","i2 i20","i20","2 s cTypeDefOrRef",
"i2 i23","i23","2 s b","2 i6 cHasSemantics","i2 cMethodDefOrRef cMethodDefOrRef","s","b",
"2 cMemberForwarded s i26","4 i4","4 4","4","4 2 2 2 2 4 b s s","4","4 4 4","2 2 2 2 4 b s s b","4 i35",
"4 4 4 i35","4 s b","4 4 s s cImplementation","4 4 s cImplementation","i2 i2","2 2 cTypeOrMethodDef s",
"cMethodDefOrRef b","i42 cTypeDefOrRef"]

def _u(data,off,size): return int.from_bytes(data[off:off+size],"little")

def dotnet_names(path):
    data=Path(path).read_bytes()
    if data[:2]!=b"MZ": raise ValueError("not a PE file")
    pe=_u(data,0x3c,4)
    if data[pe:pe+4]!=b"PE\0\0": raise ValueError("not a PE file")
    sections_n=_u(data,pe+6,2); opt_size=_u(data,pe+20,2); opt=pe+24
    magic=_u(data,opt,2); dirs=opt+(112 if magic==0x20b else 96)
    cli_rva=_u(data,dirs+14*8,4)
    if not cli_rva: raise ValueError("no CLI header")
    sections=[]
    for i in range(sections_n):
        o=opt+opt_size+i*40
        sections.append((_u(data,o+12,4),_u(data,o+8,4),_u(data,o+20,4),_u(data,o+16,4)))
    def rva_off(rva):
        for va,vsize,raw,rsize in sections:
            if va<=rva<va+max(vsize,rsize): return raw+(rva-va)
        raise ValueError("RVA outside sections")
    cli=rva_off(cli_rva); meta_rva=_u(data,cli+8,4); meta=rva_off(meta_rva)
    if data[meta:meta+4]!=b"BSJB": raise ValueError("no metadata root")
    ver_len=_u(data,meta+12,4); p=meta+16+((ver_len+3)&~3)
    streams_n=_u(data,p+2,2); p+=4; streams={}
    for _ in range(streams_n):
        off,size=_u(data,p,4),_u(data,p+4,4); p+=8; end=data.index(b"\0",p)
        name=data[p:end].decode(); p+=((end-p+4)//4)*4
        streams[name]=(meta+off,size)
    tables_off,_=streams.get("#~",streams.get("#-", (None,None)))
    if tables_off is None: raise ValueError("no tables stream")
    str_off,str_size=streams["#Strings"]
    def string(idx):
        if idx==0: return ""
        start=str_off+idx; end=data.index(b"\0",start,str_off+str_size)
        return data[start:end].decode("utf-8","replace")
    heap_sizes=data[tables_off+6]; valid=_u(data,tables_off+8,8)
    p=tables_off+24; counts=[0]*45
    for t in range(45):
        if valid>>t&1: counts[t]=_u(data,p,4); p+=4
    def col_size(col):
        if col in "24": return int(col)
        if col=="s": return 4 if heap_sizes&1 else 2
        if col=="g": return 4 if heap_sizes&2 else 2
        if col=="b": return 4 if heap_sizes&4 else 2
        if col.startswith("i"): return 2 if counts[int(col[1:])]<65536 else 4
        tables,bits=CODED[col[1:]]
        return 2 if max((counts[t] for t in tables if t is not None),default=0)<(1<<(16-bits)) else 4
    parsed={}
    for t,schema in enumerate(SCHEMAS):
        cols=schema.split(); sizes=[col_size(c) for c in cols]; row_size=sum(sizes)
        rows=[]
        for r in range(counts[t]):
            off=p+r*row_size; vals=[]
            for c,size in zip(cols,sizes):
                v=_u(data,off,size); off+=size
                vals.append(string(v) if c=="s" else v)
            rows.append(vals)
        parsed[t]=rows; p+=counts[t]*row_size
    types=[]
    typedefs=parsed[2]
    # NestedClass table (41): nested TypeDef row, enclosing TypeDef row,
    # both 1-based. A nested type's own namespace column is empty, so
    # namespace+name alone collapses distinct nested types that share a
    # leaf name (for example several Entry/EntryData/TriggerType types)
    # into one ambiguous bare name. Resolve the declaring chain into a
    # full name using the decompiler's Namespace.Outer+Inner spelling.
    enclosing={row[0]-1:row[1]-1 for row in parsed[41]
               if 0<row[0]<=len(typedefs) and 0<row[1]<=len(typedefs)}
    full_names={}
    def full_name(index,seen=()):
        if index in full_names: return full_names[index]
        row=typedefs[index]
        parent=enclosing.get(index)
        if parent is None or parent in seen or parent==index:
            result=(row[2]+"."+row[1]) if row[2] else row[1]
        else:
            result=full_name(parent,seen+(index,))+"+"+row[1]
        full_names[index]=result
        return result
    for i,row in enumerate(typedefs):
        nxt=typedefs[i+1] if i+1<len(typedefs) else None
        f0,f1=row[4]-1,(nxt[4]-1 if nxt else counts[4])
        m0,m1=row[5]-1,(nxt[5]-1 if nxt else counts[6])
        types.append({"namespace":row[2],"name":row[1],
          "full_name":full_name(i),
          "fields":[parsed[4][j][1] for j in range(max(f0,0),min(f1,counts[4]))],
          "methods":[parsed[6][j][3] for j in range(max(m0,0),min(m1,counts[6]))]})
    return {
      "assembly":[r[7] for r in parsed[32]],
      "assembly_refs":[r[6] for r in parsed[35]],
      "types":types,
      "type_refs":[{"namespace":r[2],"name":r[1]} for r in parsed[1]],
      "member_refs":[r[1] for r in parsed[10]],
      "properties":[r[1] for r in parsed[23]],
      "events":[r[1] for r in parsed[20]],
      "files":[r[1] for r in parsed[38]],
      "exported_types":[{"namespace":r[3],"name":r[2]} for r in parsed[39]],
    }

def managed_inventory(root):
    out=[]
    for p in sorted(root.rglob("*.dll")):
        # Managed assemblies only; native DLLs have no CLI header and are skipped.
        try: info=dotnet_names(p)
        except Exception: continue
        out.append({"path":_rel(root,p),**info})
    return out

# ---------- optional AssetStudio asset lists (names only) ----------
def assetstudio_names(root, dll, dotnet="dotnet", limit=None):
    """Run AssetStudioModCLI dump+asset-list per bundle; keep only list XML names.

    Dump output itself is discarded in a temp dir. This can be slow on a full
    install; --assetstudio-limit exists for a smoke test.
    """
    bundles=sorted(root.rglob("*.bundle"))+sorted(root.rglob("*.assets"))+sorted(root.rglob("resources.assets"))
    if limit: bundles=bundles[:limit]
    managed=next((p.parent for p in root.rglob("Assembly-CSharp.dll")),None)
    results=[]
    with tempfile.TemporaryDirectory(prefix="atlas-inventory-") as td:
        for i,bundle in enumerate(bundles):
            out=Path(td)/str(i); out.mkdir()
            cmd=[dotnet,str(dll),str(bundle),"-o",str(out),"-m","dump","-g","none",
                 "-f","assetName_pathID","--export-asset-list","xml"]
            if managed: cmd+=["--assembly-folder",str(managed)]
            try:
                proc=subprocess.run(cmd,capture_output=True,text=True,timeout=1800)
                names=[]
                for xml in out.rglob("*.xml"):
                    try:
                        for el in ET.parse(xml).iter():
                            name=el.get("Name") or el.get("name")
                            if name: names.append({"name":name,"type":el.get("Type") or el.get("type"),
                                                   "container":el.get("Container")})
                    except ET.ParseError: pass
                results.append({"path":_rel(root,bundle),"returncode":proc.returncode,
                                "assets":names,"stderr_tail":proc.stderr[-500:] if proc.returncode else ""})
            except Exception as e:
                results.append({"path":_rel(root,bundle),"error":str(e)})
            print(f"AssetStudio {i+1}/{len(bundles)} {bundle.name}",file=sys.stderr)
    return results

def main(argv=None):
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument("game",type=Path,help="game install/data folder (read-only)")
    ap.add_argument("-o","--output",type=Path,default=Path("atlas-inventory.zip"))
    ap.add_argument("--hashes",action="store_true",help="include SHA-256 of every file (slow)")
    ap.add_argument("--assetstudio",type=Path,help="path to AssetStudioModCLI.dll for asset names")
    ap.add_argument("--assetstudio-limit",type=int,help="only process first N bundles (smoke test)")
    ap.add_argument("--dotnet",default="dotnet")
    a=ap.parse_args(argv)
    root=a.game.expanduser().resolve()
    if not root.is_dir(): ap.error(f"not a directory: {root}")
    inventory={
      "format":"atlas-names-only-inventory/1",
      "game_folder_name":root.name,
      "note":"Names/sizes only. No game file contents, asset data, serialized values or source code.",
      "files":file_tree(root,a.hashes),
      "addressables_catalogs":find_catalogs(root),
      "managed_assemblies":managed_inventory(root),
    }
    if a.assetstudio:
        inventory["assetstudio_asset_lists"]=assetstudio_names(
            root,a.assetstudio.expanduser().resolve(),a.dotnet,a.assetstudio_limit)
    summary={
      "files":len(inventory["files"]),
      "catalogs":len(inventory["addressables_catalogs"]),
      "catalog_internal_ids":sum(len(c.get("internal_ids",[])) for c in inventory["addressables_catalogs"]),
      "managed_assemblies":len(inventory["managed_assemblies"]),
      "types":sum(len(m["types"]) for m in inventory["managed_assemblies"]),
      "fields":sum(len(t["fields"]) for m in inventory["managed_assemblies"] for t in m["types"]),
      "methods":sum(len(t["methods"]) for m in inventory["managed_assemblies"] for t in m["types"]),
    }
    inventory["summary"]=summary
    out=a.output.expanduser()
    if out.suffix.lower()==".zip":
        with zipfile.ZipFile(out,"w",zipfile.ZIP_DEFLATED) as z:
            z.writestr("inventory.json",json.dumps(inventory,ensure_ascii=False,indent=1))
            z.writestr("summary.json",json.dumps(summary,indent=2))
    else:
        out.write_text(json.dumps(inventory,ensure_ascii=False,indent=1),encoding="utf-8")
    print(json.dumps(summary,indent=2)); print(f"Wrote {out}")
    return 0

if __name__=="__main__":
    raise SystemExit(main())
