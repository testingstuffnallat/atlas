import json, struct, tempfile, unittest, zipfile
from pathlib import Path
import atlas_inventory as inv

class InventoryTests(unittest.TestCase):
    def test_file_tree_and_catalog_json(self):
        with tempfile.TemporaryDirectory() as td:
            root=Path(td); (root/"StreamingAssets/aa").mkdir(parents=True)
            (root/"a.txt").write_text("secret contents")
            (root/"StreamingAssets/aa/catalog.json").write_text(json.dumps({
                "m_LocatorId":"AddressablesMainContentCatalog","m_ProviderIds":["P"],
                "m_InternalIds":["{UnityEngine.AddressableAssets.Addressables.RuntimePath}/x.bundle","Assets/UI/PDA.prefab"]}))
            rows=inv.file_tree(root)
            self.assertEqual([r["path"] for r in rows],
                             ["StreamingAssets/aa/catalog.json","a.txt"])
            # Paths are POSIX-style on every OS, including Windows.
            self.assertTrue(all("\\" not in r["path"] for r in rows))
            self.assertNotIn("secret",json.dumps(rows))
            cats=inv.find_catalogs(root)
            self.assertEqual(cats[0]["internal_ids"][1],"Assets/UI/PDA.prefab")

    def test_binary_catalog_names(self):
        def s(v):
            b=v.encode(); return bytes([len(b)])+b
        def ss(vals): return struct.pack("<i",len(vals))+b"".join(s(v) for v in vals)
        data=s("AddressablesMainContentCatalog")
        for _ in range(2): data+=b"".join(s(x) for x in ["a","b","c","d"])
        data+=struct.pack("<i",1)+b"".join(s(x) for x in ["a","b","c","d"])
        data+=ss(["Provider"])+ss(["one.bundle","Assets/UI/Hand.png"])
        with tempfile.TemporaryDirectory() as td:
            p=Path(td)/"catalog.bin"; p.write_bytes(data)
            self.assertEqual(inv.catalog_names(p)["internal_ids"],
                             ["one.bundle","Assets/UI/Hand.png"])

    def test_main_zip_has_no_file_contents(self):
        with tempfile.TemporaryDirectory() as td:
            root=Path(td)/"Game"; root.mkdir(); (root/"x.txt").write_text("DO NOT INCLUDE")
            out=Path(td)/"out.zip"
            self.assertEqual(inv.main([str(root),"-o",str(out)]),0)
            with zipfile.ZipFile(out) as z:
                text=z.read("inventory.json").decode()
            self.assertIn("x.txt",text); self.assertNotIn("DO NOT INCLUDE",text)

    def test_dotnet_metadata_names(self):
        strings=b"\0Assembly-CSharp\0Foo\0Bar\0field1\0Method1\0"
        off={n:strings.index(n.encode()) for n in
             ["Assembly-CSharp","Foo","Bar","field1","Method1"]}
        valid=(1<<2)|(1<<4)|(1<<6)|(1<<32)
        tables=struct.pack("<IBBBBQQ",0,2,0,0,0,valid,0)
        tables+=struct.pack("<IIII",1,1,1,1)  # TypeDef, Field, MethodDef, Assembly
        tables+=struct.pack("<IHHHHH",0,off["Foo"],off["Bar"],0,1,1)
        tables+=struct.pack("<HHH",0,off["field1"],0)
        tables+=struct.pack("<IHHHHH",0,0,0,off["Method1"],0,1)
        tables+=struct.pack("<IHHHHIHHH",0,1,0,0,0,0,0,off["Assembly-CSharp"],0)
        version=b"v4.0.30319\0\0"
        streams=b""
        meta_len=16+len(version)+4
        stream_headers_len=0
        for name in (b"#~",b"#Strings"):
            stream_headers_len+=8+((len(name)+4)//4)*4 if len(name)%4 else 8+len(name)+4
        tables_off=meta_len+stream_headers_len
        strings_off=tables_off+len(tables)
        for name,offv,size in [(b"#~",tables_off,len(tables)),
                               (b"#Strings",strings_off,len(strings))]:
            streams+=struct.pack("<II",offv,size)+name+b"\0"*(4-len(name)%4)
        metadata=b"BSJB"+struct.pack("<HHI",1,1,0)+struct.pack("<I",len(version))+version
        metadata+=struct.pack("<HH",0,2)+streams+tables+strings
        # Minimal PE32: DOS stub, PE header, one .text section at RVA 4096.
        data=bytearray(4096); data[:2]=b"MZ"; struct.pack_into("<I",data,0x3c,128)
        pe=128; data[pe:pe+4]=b"PE\0\0"
        struct.pack_into("<HHIIIHH",data,pe+4,0x14c,1,0,0,0,224,0x2102)
        opt=pe+24; struct.pack_into("<H",data,opt,0x10b)
        struct.pack_into("<II",data,opt+96+14*8,4096,72)  # CLI directory
        sec=opt+224; data[sec:sec+5]=b".text"
        struct.pack_into("<IIII",data,sec+8,2048,4096,2048,512)
        struct.pack_into("<I",data,512+8,4096+512)  # metadata RVA
        data[1024:1024+len(metadata)]=metadata
        with tempfile.TemporaryDirectory() as td:
            p=Path(td)/"Assembly-CSharp.dll"; p.write_bytes(data)
            info=inv.dotnet_names(p)
        self.assertEqual(info["assembly"],["Assembly-CSharp"])
        self.assertEqual(info["types"],[{"namespace":"Bar","name":"Foo",
                                         "full_name":"Bar.Foo",
                                         "fields":["field1"],"methods":["Method1"]}])

    def test_nested_types_get_full_names(self):
        # Two nested Entry types under different outers, plus the
        # outers: leaf names collide, full names must not.
        names=["Assembly-CSharp","OuterA","Entry","OuterB","Ns","goalField"]
        strings=b"\0"+b"\0".join(n.encode() for n in names)+b"\0"
        off={n:strings.index(n.encode()) for n in names}
        valid=(1<<2)|(1<<4)|(1<<32)|(1<<41)
        tables=struct.pack("<IBBBBQQ",0,2,0,0,0,valid,0)
        tables+=struct.pack("<IIII",4,2,1,2)  # TypeDef, Field, Assembly, NestedClass
        # TypeDef rows: flags, name, namespace, extends, fieldList, methodList
        tables+=struct.pack("<IHHHHH",0,off["OuterA"],off["Ns"],0,1,1)
        tables+=struct.pack("<IHHHHH",0,off["Entry"],0,0,1,1)
        tables+=struct.pack("<IHHHHH",0,off["OuterB"],off["Ns"],0,2,1)
        tables+=struct.pack("<IHHHHH",0,off["Entry"],0,0,2,1)
        tables+=struct.pack("<HHH",0,off["goalField"],0)
        tables+=struct.pack("<HHH",0,off["goalField"],0)
        tables+=struct.pack("<IHHHHIHHH",0,1,0,0,0,0,0,off["Assembly-CSharp"],0)
        tables+=struct.pack("<HHHH",2,1,4,3)  # NestedClass: nested, enclosing
        version=b"v4.0.30319\0\0"
        streams=b"";meta_len=16+len(version)+4;stream_headers_len=0
        for name in (b"#~",b"#Strings"):
            stream_headers_len+=8+((len(name)+4)//4)*4 if len(name)%4 else 8+len(name)+4
        tables_off=meta_len+stream_headers_len;strings_off=tables_off+len(tables)
        for name,offv,size in [(b"#~",tables_off,len(tables)),(b"#Strings",strings_off,len(strings))]:
            streams+=struct.pack("<II",offv,size)+name+b"\0"*(4-len(name)%4)
        metadata=b"BSJB"+struct.pack("<HHI",1,1,0)+struct.pack("<I",len(version))+version
        metadata+=struct.pack("<HH",0,2)+streams+tables+strings
        data=bytearray(4096);data[:2]=b"MZ";struct.pack_into("<I",data,0x3c,128)
        pe=128;data[pe:pe+4]=b"PE\0\0"
        struct.pack_into("<HHIIIHH",data,pe+4,0x14c,1,0,0,0,224,0x2102)
        opt=pe+24;struct.pack_into("<H",data,opt,0x10b)
        struct.pack_into("<II",data,opt+96+14*8,4096,72)
        sec=opt+224;data[sec:sec+5]=b".text"
        struct.pack_into("<IIII",data,sec+8,2048,4096,2048,512)
        struct.pack_into("<I",data,512+8,4096+512)
        data[1024:1024+len(metadata)]=metadata
        with tempfile.TemporaryDirectory() as td:
            p=Path(td)/"Assembly-CSharp.dll";p.write_bytes(data)
            info=inv.dotnet_names(p)
        self.assertEqual([t["full_name"] for t in info["types"]],
                         ["Ns.OuterA","Ns.OuterA+Entry","Ns.OuterB","Ns.OuterB+Entry"])

    def test_native_dll_skipped(self):
        with tempfile.TemporaryDirectory() as td:
            root=Path(td); (root/"native.dll").write_bytes(b"MZ"+b"\0"*100)
            self.assertEqual(inv.managed_inventory(root),[])

if __name__=="__main__": unittest.main()
