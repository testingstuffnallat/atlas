// Authored schema reader. Game assemblies are opened as metadata, never executed.
using Mono.Cecil;
using System.Text.Json;
using ICSharpCode.Decompiler;
using ICSharpCode.Decompiler.CSharp;
using ICSharpCode.Decompiler.TypeSystem;
// Evidence writes are atomic: a partial/killed run never leaves a
// truncated file that reuse-by-existence would trust.
void WriteAtomic(string path,string contents){var full=Path.GetFullPath(path);Directory.CreateDirectory(Path.GetDirectoryName(full)!);var temp=full+".tmp-"+Guid.NewGuid().ToString("N");File.WriteAllText(temp,contents);File.Move(temp,full,true);}
// Optional model dependency inspection uses the user's downloaded AssetStudio runtime.
// Reflection keeps that tool and its dependencies out of the distributed schema reader.
if(args.Length>=4 && args[0]=="--scene-transforms") {
 var tool=Path.GetFullPath(args[1]);var folder=Path.GetDirectoryName(tool)!;
 System.Runtime.Loader.AssemblyLoadContext.Default.Resolving += (_,name) => {var candidate=Path.Combine(folder,name.Name+".dll");return File.Exists(candidate)?System.Runtime.Loader.AssemblyLoadContext.Default.LoadFromAssemblyPath(candidate):null;};
 var studio=System.Runtime.Loader.AssemblyLoadContext.Default.LoadFromAssemblyPath(tool);
 var managerType=studio.GetType("AssetStudio.AssetsManager",true)!;var manager=Activator.CreateInstance(managerType)!;
 var kindType=studio.GetType("AssetStudio.ClassIDType",true)!;var filter=Array.CreateInstance(kindType,2);filter.SetValue(Enum.Parse(kindType,"GameObject"),0);filter.SetValue(Enum.Parse(kindType,"Transform"),1);managerType.GetMethod("SetAssetFilter",new[]{filter.GetType()})!.Invoke(manager,new object[]{filter});
 managerType.GetMethod("LoadFilesAndFolders",new[]{typeof(string[])})!.Invoke(manager,new object[]{args.Skip(3).Select(Path.GetFullPath).ToArray()});
 object? F(object obj,string name) {for(var t=obj.GetType();t!=null;t=t.BaseType){var f=t.GetField(name,System.Reflection.BindingFlags.Instance|System.Reflection.BindingFlags.Public|System.Reflection.BindingFlags.NonPublic|System.Reflection.BindingFlags.DeclaredOnly);if(f!=null)return f.GetValue(obj);}return null;}
 object Ptr(object pointer) => new {file=Convert.ToInt32(F(pointer,"m_FileID")),path=Convert.ToString(F(pointer,"m_PathID"))};
 float[] V(object value,int count) => new[]{"X","Y","Z","W"}.Take(count).Select(k=>Convert.ToSingle(F(value,k))).ToArray();
 var result=new Dictionary<string,object>();var files=(System.Collections.IEnumerable)managerType.GetField("AssetsFileList")!.GetValue(manager)!;
 foreach(var file in files) {
  var name=Convert.ToString(F(file!,"fileName"))!;var records=new Dictionary<string,object>();var objects=(System.Collections.IEnumerable)F(file!,"Objects")!;
  var external=((System.Collections.IEnumerable)F(file!,"m_Externals")!).Cast<object>().Select(e=>Convert.ToString(F(e,"fileName"))).ToArray();
  foreach(var entry in objects) {var obj=entry!.GetType().GetProperty("Value")?.GetValue(entry)??entry;var kind=Convert.ToString(F(obj,"type"));var id=Convert.ToString(F(obj,"m_PathID"))!;
   if(kind=="GameObject") records[id]=new {kind,name=Convert.ToString(F(obj,"m_Name")),components=((System.Collections.IEnumerable)F(obj,"m_Components")!).Cast<object>().Select(Ptr).ToArray()};
   else if(kind=="Transform") records[id]=new {kind,game_object=Ptr(F(obj,"m_GameObject")!),position=V(F(obj,"m_LocalPosition")!,3),rotation=V(F(obj,"m_LocalRotation")!,4),scale=V(F(obj,"m_LocalScale")!,3),parent=Ptr(F(obj,"m_Father")!)};
  }
  result[name]=new {externals=external,objects=records};
 }
 WriteAtomic(args[2],JsonSerializer.Serialize(result));managerType.GetMethod("Clear")!.Invoke(manager,null);return;
}
if(args.Length==3 && args[0]=="--console-commands") {
 // Console commands are discovered from the assembly itself, never a
 // bundled list: handler methods named OnConsoleCommand_<command>,
 // methods carrying a console-command attribute whose first argument
 // names the command, and registration calls naming a command string.
 // A registration may pass a callback delegate instead of relying on
 // the naming convention; that target is a handler too, whatever it
 // is called. Handler bodies are decompiled so parameter use can be
 // read from the game's own parsing code; the assembly is never
 // executed. Many handlers only forward the notification object to a
 // helper (a staged-construction coroutine, a shared goto routine),
 // so evidence follows intra-assembly calls whose callee takes a
 // Notification parameter, bounded in depth and count.
 // Mode-specific names: top-level locals share one declaration space with
 // the fallthrough mode below, so plain resolver/assembly/decompiler
 // here would collide with its declarations (CS0136).
 var commandResolver=new DefaultAssemblyResolver();commandResolver.AddSearchDirectory(Path.GetDirectoryName(Path.GetFullPath(args[1])));
 using var commandAssembly=AssemblyDefinition.ReadAssembly(args[1],new ReaderParameters {AssemblyResolver=commandResolver});
 IEnumerable<TypeDefinition> AllTypes(IEnumerable<TypeDefinition> roots) {foreach(var t in roots){yield return t;foreach(var child in AllTypes(t.NestedTypes))yield return child;}}
 var allTypes=AllTypes(commandAssembly.MainModule.Types).ToList();
 var handlers=new List<(string Command,TypeDefinition Type,MethodDefinition Method,string Via)>();
 var registrations=new List<object>();
 foreach(var type in allTypes) foreach(var method in type.Methods) {
  if(method.Name.StartsWith("OnConsoleCommand_") && method.Name.Length>"OnConsoleCommand_".Length)
   handlers.Add((method.Name["OnConsoleCommand_".Length..],type,method,"handler"));
  foreach(var attribute in method.CustomAttributes) {
   var attributeName=attribute.AttributeType.Name;
   if(!attributeName.Contains("ConsoleCommand") && !attributeName.Contains("CheatCommand")) continue;
   var named=attribute.ConstructorArguments.Select(a=>a.Value as string).FirstOrDefault(s=>!string.IsNullOrWhiteSpace(s));
   handlers.Add((named ?? method.Name,type,method,"attribute"));
  }
  if(!method.HasBody) continue;
  // Registration calls are recognised at the call site, looking back
  // over the argument loads: a command string literal and, for the
  // callback overload, an ldftn naming the handler method. Scanning
  // forward from the literal instead stops at that ldftn, which is
  // also a method reference, and misses every callback registration.
  var il=method.Body.Instructions;
  for(int i=0;i<il.Count;i++) {
   if(il[i].Operand is not MethodReference call) continue;
   if(!(call.Name.Contains("RegisterConsoleCommand") || call.Name.Contains("AddConsoleCommand") || call.Name=="RegisterCommand")) continue;
   if(!call.DeclaringType.Name.Contains("Console")) continue;
   string? commandLiteral=null;MethodReference? callbackReference=null;
   for(int j=i-1;j>=Math.Max(0,i-10);j--) {
    // Only argument loads belong to this call. Any other call ends
    // the window, so an ldftn from a preceding event subscription
    // is not mistaken for this registration's callback.
    if(il[j].OpCode.Code is Mono.Cecil.Cil.Code.Call or Mono.Cecil.Cil.Code.Callvirt or Mono.Cecil.Cil.Code.Calli) break;
    if(il[j].OpCode.FlowControl is Mono.Cecil.Cil.FlowControl.Branch or Mono.Cecil.Cil.FlowControl.Cond_Branch or Mono.Cecil.Cil.FlowControl.Return) break;
    if(callbackReference==null && il[j].OpCode.Code is Mono.Cecil.Cil.Code.Ldftn or Mono.Cecil.Cil.Code.Ldvirtftn && il[j].Operand is MethodReference target)
     callbackReference=target;
    if(commandLiteral==null && il[j].OpCode.Code==Mono.Cecil.Cil.Code.Ldstr && il[j].Operand is string literal && literal.Length>0 && !literal.Any(char.IsWhiteSpace))
     commandLiteral=literal;
   }
   if(commandLiteral==null) continue;
   MethodDefinition? callbackMethod=null;
   if(callbackReference!=null) {
    try { callbackMethod=callbackReference.Resolve(); } catch { callbackMethod=null; }
    if(callbackMethod!=null && callbackMethod.DeclaringType.Module!=commandAssembly.MainModule) callbackMethod=null;
   }
   registrations.Add(new {command=commandLiteral,type=type.FullName.Replace('/','+'),method=method.Name,via="registration",
    callback_type=callbackMethod?.DeclaringType.FullName.Replace('/','+'),callback_method=callbackMethod?.Name});
   if(callbackMethod!=null && !handlers.Any(h=>h.Command==commandLiteral && h.Type.FullName==callbackMethod.DeclaringType.FullName && h.Method.Name==callbackMethod.Name && h.Method.Parameters.Count==callbackMethod.Parameters.Count))
    handlers.Add((commandLiteral,callbackMethod.DeclaringType,callbackMethod,"callback"));
  }
 }
 // A callback registration can be scanned before its handler method
 // is reached in the type walk, so the same method can be recorded
 // twice for one command; keep the first record per method.
 handlers=handlers.DistinctBy(h=>h.Command+"|"+h.Type.FullName+"::"+h.Method.Name+"/"+h.Method.Parameters.Count).ToList();
 // Evidence methods per handler: the handler plus helpers it forwards
 // the notification to. Parser helpers taking (notification, index)
 // are followed too; their bodies index the argument table by a
 // variable, so they add no literal parameter evidence of their own.
 string CommandMethodKey(MethodDefinition m)=>m.DeclaringType.FullName+"::"+m.Name+"/"+m.Parameters.Count;
 List<MethodDefinition> CommandEvidenceMethods(MethodDefinition root) {
  var found=new List<MethodDefinition>();var seen=new HashSet<string>();
  var queue=new Queue<(MethodDefinition Method,int Depth)>();
  queue.Enqueue((root,0));
  while(queue.Count>0 && found.Count<16) {
   var (current,depth)=queue.Dequeue();
   if(!seen.Add(CommandMethodKey(current))) continue;
   found.Add(current);
   if(depth>=4 || !current.HasBody) continue;
   foreach(var instruction in current.Body.Instructions) {
    if(instruction.Operand is not MethodReference reference) continue;
    if(instruction.OpCode.Code is not (Mono.Cecil.Cil.Code.Call or Mono.Cecil.Cil.Code.Callvirt)) continue;
    MethodDefinition? callee=null;
    try { callee=reference.Resolve(); } catch { callee=null; }
    if(callee==null || callee.DeclaringType.Module!=commandAssembly.MainModule) continue;
    if(!callee.Parameters.Any(p=>p.ParameterType.Name=="Notification")) continue;
    if(!seen.Contains(CommandMethodKey(callee))) queue.Enqueue((callee,depth+1));
   }
  }
  return found;
 }
 var commandEvidence=handlers.Select(h=>CommandEvidenceMethods(h.Method)).ToList();
 // Direct callees of the evidence methods, in the game assembly or
 // its firstpass sibling: a handler often only forwards a parsed
 // value (GraphicsUtil.SetFrameRate(frameRate), KnownTech.Add(result),
 // CraftData.IsAllowed(result)), and the callee body is where a clamp,
 // an excluded enum member or a blacklist check is proven. Bounded
 // per handler; the extractor matches a call site to a callee by
 // declaring type, method name and argument count, so an unrelated
 // callee in this list proves nothing on its own.
 var commandAssemblyFolder=Path.GetDirectoryName(Path.GetFullPath(args[1]))!;
 bool CommandIsGameModule(ModuleDefinition module) =>
  module==commandAssembly.MainModule ||
  (module.FileName!=null && module.FileName.EndsWith("-firstpass.dll",StringComparison.OrdinalIgnoreCase));
 List<MethodDefinition> CommandCalleeMethods(List<MethodDefinition> evidenceMethods) {
  var found=new List<MethodDefinition>();
  var seen=new HashSet<string>(evidenceMethods.Select(CommandMethodKey));
  foreach(var current in evidenceMethods) {
   if(!current.HasBody) continue;
   foreach(var instruction in current.Body.Instructions) {
    if(found.Count>=64) return found;
    if(instruction.Operand is not MethodReference reference) continue;
    if(instruction.OpCode.Code is not (Mono.Cecil.Cil.Code.Call or Mono.Cecil.Cil.Code.Callvirt)) continue;
    MethodDefinition? callee=null;
    try { callee=reference.Resolve(); } catch { callee=null; }
    if(callee==null || !callee.HasBody || callee.IsConstructor) continue;
    if(!CommandIsGameModule(callee.DeclaringType.Module)) continue;
    if(seen.Add(CommandMethodKey(callee))) found.Add(callee);
   }
  }
  return found;
 }
 var commandCallees=commandEvidence.Select(CommandCalleeMethods).ToList();
 var commandDecompilers=new Dictionary<string,CSharpDecompiler>();
 CSharpDecompiler CommandDecompilerFor(ModuleDefinition module) {
  var path=module==commandAssembly.MainModule
   ? Path.GetFullPath(args[1])
   : Path.Combine(commandAssemblyFolder,module.FileName!);
  if(!commandDecompilers.TryGetValue(path,out var found)) {
   found=new CSharpDecompiler(path,new DecompilerSettings {ThrowOnAssemblyResolveErrors=false});
   commandDecompilers[path]=found;
  }
  return found;
 }
 var decompiled=new Dictionary<string,string>();
 var failures=new List<object>();
 foreach(var type in commandEvidence.Concat(commandCallees).SelectMany(e=>e).Select(m=>m.DeclaringType).DistinctBy(t=>t.Module.FileName+"|"+t.FullName)) {
  try { decompiled[type.Module.FileName+"|"+type.FullName]=CommandDecompilerFor(type.Module).DecompileTypeAsString(new FullTypeName(type.FullName.Replace('/','+'))); }
  catch(Exception error) { failures.Add(new {type=type.FullName.Replace('/','+'),error=error.Message}); }
 }
 string MethodText(TypeDefinition type,MethodDefinition method) {
  if(!decompiled.TryGetValue(type.Module.FileName+"|"+type.FullName,out var text)) return "";
  // The first "Name(" in a type is often a call site, not the
  // declaration: a handler calling its own ParseFloat helper looks
  // declaration-shaped to a naive scan. Declarations sit at the
  // shallowest indent of any occurrence, their line prefix is only
  // modifiers and a return type (no '(', '=', or control keyword),
  // and a body brace follows before any semicolon.
  var needle=method.Name+"(";var at=-1;var bestIndent=int.MaxValue;var searchFrom=0;
  while(searchFrom<text.Length) {
   var candidate=text.IndexOf(needle,searchFrom,StringComparison.Ordinal);
   if(candidate<0) break;
   searchFrom=candidate+needle.Length;
   if(candidate>0 && text[candidate-1]=='.') continue;
   var lineStart=text.LastIndexOf('\n',candidate)+1;
   var linePrefix=text[lineStart..candidate];
   var indent=linePrefix.TakeWhile(c=>c=='\t' || c==' ').Count();
   var prefix=linePrefix.Trim();
   if(prefix.Length==0 || prefix.Contains('(') || prefix.Contains('=') || prefix.Contains('?')) continue;
   if(prefix.StartsWith("if") || prefix.StartsWith("while") || prefix.StartsWith("return") || prefix.StartsWith("else")) continue;
   var brace=text.IndexOf('{',candidate);var semicolon=text.IndexOf(';',candidate);
   if(brace<0 || (semicolon>=0 && semicolon<brace)) continue;
   if(indent<bestIndent){bestIndent=indent;at=candidate;}
  }
  if(at<0) at=text.IndexOf(needle,StringComparison.Ordinal);
  if(at<0) return "";
  var open=text.IndexOf('{',at);if(open<0) return text[at..];
  var depth=0;var inString=false;var inChar=false;var escaped=false;
  for(int i=open;i<text.Length;i++) {
   var c=text[i];
   if(escaped){escaped=false;continue;}
   if(c=='\\' && (inString||inChar)){escaped=true;continue;}
   if(inString){if(c=='"')inString=false;continue;}
   if(inChar){if(c=='\'')inChar=false;continue;}
   if(c=='"')inString=true;else if(c=='\'')inChar=true;
   else if(c=='{')depth++;
   else if(c=='}' && --depth==0) return text[at..(i+1)];
  }
  return text[at..];
 }
 var records=handlers.Select((h,index)=>new {
  command=h.Command,
  type=h.Type.FullName.Replace('/','+'),
  method=h.Method.Name,
  via=h.Via,
  parameters=h.Method.Parameters.Select(p=>new {name=p.Name,type=p.ParameterType.FullName.Replace('/','+'),optional=p.IsOptional}).ToArray(),
  source=MethodText(h.Type,h.Method),
  sources=commandEvidence[index].Select(m=>new {
   type=m.DeclaringType.FullName.Replace('/','+'),
   method=m.Name,
   source=MethodText(m.DeclaringType,m),
  }).ToArray(),
  callees=commandCallees[index].Select(m=>new {
   type=m.DeclaringType.FullName.Replace('/','+'),
   method=m.Name,
   parameters=m.Parameters.Select(p=>new {name=p.Name,type=p.ParameterType.FullName.Replace('/','+'),optional=p.IsOptional}).ToArray(),
   source=MethodText(m.DeclaringType,m),
  }).ToArray(),
 }).ToArray();
 // Field initializers of every evidence/callee type: a static table a
 // handler matches against (a platform-id dictionary), a blacklist a
 // callee checks membership in, and numeric bounds a clamp reads from
 // fields all live in initializers, not method bodies. Only
 // declarations with an access modifier count, so locals never match;
 // the extractor only reads a field a handler or callee actually
 // references, and fails loudly when that field's initializer is
 // absent or was too large to record.
 var commandFieldInitializers=new List<object>();
 var commandFieldSeen=new HashSet<string>();
 foreach(var type in commandEvidence.Concat(commandCallees).SelectMany(e=>e).Select(m=>m.DeclaringType).DistinctBy(t=>t.Module.FileName+"|"+t.FullName)) {
  if(!decompiled.TryGetValue(type.Module.FileName+"|"+type.FullName,out var typeText)) continue;
  foreach(System.Text.RegularExpressions.Match match in System.Text.RegularExpressions.Regex.Matches(
   typeText,
   @"(?m)^[ \t]*(?:public|private|protected|internal)(?:[ \t]+(?:static|readonly|const|volatile|sealed|new|unsafe))*[ \t]+[\w<>\[\],.? ]+?[ \t]+(\w+)[ \t]*=[ \t]*")) {
   var fieldName=match.Groups[1].Value;
   if(!commandFieldSeen.Add(type.FullName+"|"+fieldName)) continue;
   var start=match.Index;var depth=0;var inString=false;var inChar=false;var escaped=false;var end=-1;
   for(int i=match.Index+match.Length;i<typeText.Length;i++) {
    var c=typeText[i];
    if(escaped){escaped=false;continue;}
    if(c=='\\' && (inString||inChar)){escaped=true;continue;}
    if(inString){if(c=='"')inString=false;continue;}
    if(inChar){if(c=='\'')inChar=false;continue;}
    if(c=='"')inString=true;else if(c=='\'')inChar=true;
    else if(c is '{' or '(' or '[')depth++;
    else if(c is '}' or ')' or ']')depth--;
    else if(c==';' && depth==0){end=i+1;break;}
   }
   if(end<0) continue;
   var declaration=typeText[start..end].Trim();
   if(declaration.Length>32768) continue;
   if(!declaration.Contains('"') && !System.Text.RegularExpressions.Regex.IsMatch(declaration,@"\b\d") && !declaration.Contains('.')) continue;
   commandFieldInitializers.Add(new {
    type=type.FullName.Replace('/','+'),
    field=fieldName,
    source=declaration,
   });
  }
 }
 Directory.CreateDirectory(Path.GetDirectoryName(Path.GetFullPath(args[2]))!);
 // Enum member lists let the extractor show a parameter's allowed
 // values when its handler converts through an enum type. Keyed by
 // full type name (nested types with '+') so same-named enums in
 // different namespaces or declaring types stay distinct.
 var enums=allTypes.Where(t=>t.IsEnum).ToDictionary(
  t=>t.FullName.Replace('/','+'),
  t=>t.Fields.Where(f=>f.HasConstant).Select(f=>f.Name).ToArray());
 // Numeric enum values beside the names: a handler may accept an
 // enum index (Enum.IsDefined) and a serialized table may key rows
 // by the numeric value (TechData recipes), neither of which the
 // declaration order alone proves.
 var commandEnumValues=allTypes.Where(t=>t.IsEnum).ToDictionary(
  t=>t.FullName.Replace('/','+'),
  t=>t.Fields.Where(f=>f.HasConstant).ToDictionary(f=>f.Name,f=>Convert.ToInt64(f.Constant)));
 // Scene-name table: AddressablesUtility maps the bare names a
 // player types (sub aurora, scene cyclops) to scene asset paths.
 // It lives in the firstpass assembly beside the game assembly, so
 // scan both; the extractor cross-checks paths against the
 // Addressables catalog before listing a name as a working value.
 var scenes=new List<object>();var sceneSeen=new HashSet<string>();
 var sceneAssemblies=new List<string>{Path.GetFullPath(args[1])};
 var assemblyFolder=Path.GetDirectoryName(Path.GetFullPath(args[1]))!;
 sceneAssemblies.AddRange(Directory.GetFiles(assemblyFolder,"*-firstpass.dll"));
 foreach(var sceneAssembly in sceneAssemblies) {
  try {
   var sceneDecompiler=new CSharpDecompiler(sceneAssembly,new DecompilerSettings {ThrowOnAssemblyResolveErrors=false});
   foreach(var type in sceneDecompiler.TypeSystem.MainModule.TypeDefinitions) {
    if(type.Name!="AddressablesUtility") continue;
    var text=sceneDecompiler.DecompileTypeAsString(new FullTypeName(type.FullName));
    foreach(System.Text.RegularExpressions.Match match in System.Text.RegularExpressions.Regex.Matches(text,"\"([^\"]+)\"\\s*,\\s*new AddressableScene\\(new AssetReference\\(\"([^\"]+\\.unity)\"\\)\\)")) {
     if(sceneSeen.Add(match.Groups[1].Value)) scenes.Add(new {name=match.Groups[1].Value,path=match.Groups[2].Value});
    }
   }
  } catch(Exception error) { failures.Add(new {type="AddressablesUtility",error=error.Message}); }
 }
 WriteAtomic(args[2],JsonSerializer.Serialize(new {handlers=records,registrations,failures,enums,enum_values=commandEnumValues,field_initializers=commandFieldInitializers,scenes}));
 Console.WriteLine($"Found {records.Length} console command handlers and {registrations.Count} registrations.");
 return;
}
if(args.Length==4 && args[0]=="--decompile-types") {
 // Batch mode: one process and one decompiler for every requested type.
 // The base planner previously spawned a process (and rebuilt the ILSpy
 // decompiler) per type, rescanning the whole assembly each time.
 // Resolve each requested name against assembly metadata first: a bare
 // global-namespace name such as AnalysisTech is not reliably found by
 // handing the raw string to FullTypeName, while the metadata full name
 // is. One bad type records a failure and the rest still decompile;
 // the process exits nonzero afterwards so callers that require every
 // type (the importer) still fail loudly instead of using partial data.
 var inspect=new CSharpDecompiler(args[1],new DecompilerSettings {ThrowOnAssemblyResolveErrors=false});
 Directory.CreateDirectory(args[3]);
 var batchResolver=new DefaultAssemblyResolver();batchResolver.AddSearchDirectory(Path.GetDirectoryName(Path.GetFullPath(args[1])));
 using var batchAssembly=AssemblyDefinition.ReadAssembly(args[1],new ReaderParameters {AssemblyResolver=batchResolver});
 IEnumerable<TypeDefinition> BatchTypes(IEnumerable<TypeDefinition> roots) {foreach(var t in roots){yield return t;foreach(var child in BatchTypes(t.NestedTypes))yield return child;}}
 var batchTypes=BatchTypes(batchAssembly.MainModule.Types).ToList();
 var failures=new List<object>();
 foreach(var name in args[2].Split(',',StringSplitOptions.RemoveEmptyEntries)) {
  var safeName=string.Concat(name.Select(c=>char.IsLetterOrDigit(c)||c=='_'||c=='.'?c:'_'));
  try {
   var matches=batchTypes.Where(t=>t.FullName.Replace('/','+')==name||t.FullName==name).ToList();
   if(matches.Count==0) matches=batchTypes.Where(t=>t.Name==name).ToList();
   if(matches.Count!=1) throw new ArgumentException(matches.Count==0?"Game type not found: "+name:"Ambiguous game type: "+name+" (candidates: "+string.Join(", ",matches.Select(t=>t.FullName.Replace('/','+')))+")");
   WriteAtomic(Path.Combine(args[3],safeName+".cs"),inspect.DecompileTypeAsString(new FullTypeName(matches[0].FullName.Replace('/','+'))));
  } catch(Exception error) {
   failures.Add(new {type=name,error=error.Message});
   Console.Error.WriteLine("Decompile failed for "+name+": "+error.Message);
  }
 }
 if(failures.Count>0) {
  WriteAtomic(Path.Combine(args[3],"decompile-failures.json"),JsonSerializer.Serialize(failures));
  Environment.ExitCode=1;
 }
 return;
}
if(args.Length==4 && args[0]=="--decompile-type") {
 var inspect=new CSharpDecompiler(args[1],new DecompilerSettings {ThrowOnAssemblyResolveErrors=false});
 var singleResolver=new DefaultAssemblyResolver();singleResolver.AddSearchDirectory(Path.GetDirectoryName(Path.GetFullPath(args[1])));
 using var singleAssembly=AssemblyDefinition.ReadAssembly(args[1],new ReaderParameters {AssemblyResolver=singleResolver});
 IEnumerable<TypeDefinition> SingleTypes(IEnumerable<TypeDefinition> roots) {foreach(var t in roots){yield return t;foreach(var child in SingleTypes(t.NestedTypes))yield return child;}}
 var singleTypes=SingleTypes(singleAssembly.MainModule.Types).ToList();
 var singleMatches=singleTypes.Where(t=>t.FullName.Replace('/','+')==args[2]||t.FullName==args[2]).ToList();
 if(singleMatches.Count==0) singleMatches=singleTypes.Where(t=>t.Name==args[2]).ToList();
 if(singleMatches.Count!=1) throw new ArgumentException(singleMatches.Count==0?"Game type not found: "+args[2]:"Ambiguous game type: "+args[2]+" (candidates: "+string.Join(", ",singleMatches.Select(t=>t.FullName.Replace('/','+')))+")");
 WriteAtomic(args[3],inspect.DecompileTypeAsString(new FullTypeName(singleMatches[0].FullName.Replace('/','+'))));return;
}
if(args.Length>=4 && (args[0]=="--asset-references" || args[0]=="--model-render-state" || args[0]=="--model-physics-state" || args[0]=="--model-skin-state")) {
 var tool=Path.GetFullPath(args[1]);var folder=Path.GetDirectoryName(tool)!;
 System.Runtime.Loader.AssemblyLoadContext.Default.Resolving += (_,name) => {var candidate=Path.Combine(folder,name.Name+".dll");return File.Exists(candidate)?System.Runtime.Loader.AssemblyLoadContext.Default.LoadFromAssemblyPath(candidate):null;};
 var studio=System.Runtime.Loader.AssemblyLoadContext.Default.LoadFromAssemblyPath(tool);
 var type=studio.GetType("AssetStudio.AssetsManager",true)!;var manager=Activator.CreateInstance(type)!;
 type.GetField("MeshLazyLoad")?.SetValue(manager,true);
 // External tables live in serialized-file metadata; skip decoding gameplay/mesh objects.
 var filterType=studio.GetType("AssetStudio.ClassIDType",true)!;var wanted=args[0]=="--model-skin-state"?new[]{"Mesh","SkinnedMeshRenderer","Animator","Avatar"}:args[0]=="--model-physics-state"?new[]{"GameObject","MeshRenderer","SkinnedMeshRenderer","BoxCollider","SphereCollider","CapsuleCollider","MeshCollider"}:args[0]=="--model-render-state"?new[]{"GameObject","MeshRenderer","SkinnedMeshRenderer"}:new[]{"AssetBundle"};var filter=Array.CreateInstance(filterType,wanted.Length);for(int i=0;i<wanted.Length;i++)filter.SetValue(Enum.Parse(filterType,wanted[i]),i);
 type.GetMethod("SetAssetFilter",new[]{filter.GetType()})!.Invoke(manager,new object[]{filter});
 type.GetMethod("LoadFilesAndFolders",new[]{typeof(string[])})!.Invoke(manager,new object[]{args.Skip(3).ToArray()});
 var files=(System.Collections.IEnumerable)type.GetField("AssetsFileList")!.GetValue(manager)!;
 if(args[0]=="--model-skin-state") {
  // Static skin evidence is read by the tool's own version-aware parser. Keep
  // sparse bone/weight data instead of treating bind-pose vertices as rigid.
  object? SkinField(object obj,string name) {for(var t=obj.GetType();t!=null;t=t.BaseType){var f=t.GetField(name,System.Reflection.BindingFlags.Instance|System.Reflection.BindingFlags.Public|System.Reflection.BindingFlags.NonPublic|System.Reflection.BindingFlags.DeclaredOnly);if(f!=null)return f.GetValue(obj);}return null;}
  var skinResult=new Dictionary<string,Dictionary<string,object>>();
  foreach(var file in files) {
   var name=Convert.ToString(SkinField(file!,"fileName"))!;var records=new Dictionary<string,object>();
   foreach(var entry in (System.Collections.IEnumerable)SkinField(file!,"Objects")!) {
    var obj=entry!.GetType().GetProperty("Value")?.GetValue(entry)??entry;
    var kind=Convert.ToString(SkinField(obj,"type"))??obj.GetType().Name;var id=Convert.ToString(SkinField(obj,"m_PathID"))!;
    if(kind=="Mesh") {
     obj.GetType().GetMethod("ProcessData")!.Invoke(obj,null);
     var bind=SkinField(obj,"m_BindPose") as Array;var weights=SkinField(obj,"m_Skin") as Array;
     var poses=new List<float[]>();if(bind!=null)foreach(var pose in bind)poses.Add(Enumerable.Range(0,16).Select(i=>Convert.ToSingle(SkinField(pose!,"M"+(i/4)+(i%4)))).ToArray());
     var skin=new List<object>();if(weights!=null)foreach(var weight in weights)skin.Add(new{weight=SkinField(weight!,"weight"),bone_index=SkinField(weight!,"boneIndex")});
     records[id]=new{kind,name=SkinField(obj,"m_Name"),vertex_count=SkinField(obj,"m_VertexCount"),bind_pose=poses,skin=skin,bone_hashes=SkinField(obj,"m_BoneNameHashes")};
    } else if(kind=="Animator") {
     var avatar=SkinField(obj,"m_Avatar");var owner=SkinField(obj,"m_GameObject");
     records[id]=new{kind,avatar=avatar==null?null:new{file_id=SkinField(avatar,"m_FileID"),path_id=Convert.ToString(SkinField(avatar,"m_PathID"))},game_object=owner==null?null:Convert.ToString(SkinField(owner,"m_PathID"))};
    } else if(kind=="Avatar") {
     records[id]=new{kind,name=SkinField(obj,"m_Name"),skeleton=SkinField(obj,"m_Avatar"),paths=SkinField(obj,"m_TOS")};
    } else if(kind=="SkinnedMeshRenderer") {
     var reader=SkinField(obj,"reader")!;var rt=reader.GetType();rt.GetMethod("Reset")!.Invoke(reader,null);Activator.CreateInstance(studio.GetType("AssetStudio.SkinnedMeshRenderer",true)!,new[]{reader});
     var remaining=Convert.ToInt64(rt.GetProperty("Remaining")!.GetValue(reader));var version=rt.GetProperty("version")?.GetValue(reader)?.ToString()??"";
     var record=new Dictionary<string,object?>{["kind"]=kind,["remaining"]=remaining,["unity_version"]=version,["supported"]=false};
     if(remaining==40 && (version.StartsWith("2019.") || version.StartsWith("2020.") || version.StartsWith("2021."))) {
      object Read(string method)=>rt.GetMethod(method,Type.EmptyTypes)!.Invoke(reader,null)!;
      record["root_bone"]=new{file_id=Convert.ToInt32(Read("ReadInt32")),path_id=Convert.ToString(Read("ReadInt64"))};
      record["local_bounds"]=Enumerable.Range(0,6).Select(_=>Convert.ToSingle(Read("ReadSingle"))).ToArray();record["dirty_bounds"]=Convert.ToBoolean(Read("ReadBoolean"));var position=rt.GetProperty("Position")!;position.SetValue(reader,(Convert.ToInt64(position.GetValue(reader))+3L)&~3L);record["supported"]=Convert.ToInt64(rt.GetProperty("Remaining")!.GetValue(reader))==0;
     }
     records[id]=record;
    }
   }
   skinResult[name]=records;
  }
  WriteAtomic(args[2],JsonSerializer.Serialize(skinResult,new JsonSerializerOptions{IncludeFields=true}));type.GetMethod("Clear")!.Invoke(manager,null);return;
 }
 if(args[0] is "--model-render-state" or "--model-physics-state") {
  var physics=args[0]=="--model-physics-state";
  object? Field(object obj,string name) {for(var t=obj.GetType();t!=null;t=t.BaseType){var f=t.GetField(name,System.Reflection.BindingFlags.Instance|System.Reflection.BindingFlags.Public|System.Reflection.BindingFlags.NonPublic|System.Reflection.BindingFlags.DeclaredOnly);if(f!=null)return f.GetValue(obj);}return null;}
  var states=new Dictionary<string,Dictionary<string,object>>();
  foreach(var file in files) {
   var name=Convert.ToString(Field(file!,"fileName"))!;var records=new Dictionary<string,object>();
   var objects=Field(file!,"Objects") as System.Collections.IEnumerable;
   if(objects!=null) foreach(var entry in objects) {
    var obj=entry!.GetType().GetProperty("Value")?.GetValue(entry)??entry;
    var kind=Convert.ToString(Field(obj,"type"))??obj.GetType().Name;
    if(kind is not ("GameObject" or "MeshRenderer" or "SkinnedMeshRenderer") && !(physics && kind is "BoxCollider" or "SphereCollider" or "CapsuleCollider" or "MeshCollider"))continue;
    var id=Convert.ToString(Field(obj,"m_PathID"))!;var enabled=Field(obj,"m_Enabled");var active=Field(obj,"m_IsActive");
    // AssetStudio intentionally skips these Unity fields in its JSON objects.
    // Its own readers establish the version-dependent base layout; read only
    // the following flags, never infer visibility from material colour.
    var reader=Field(obj,"reader")!;var readerType=reader.GetType();readerType.GetMethod("Reset")!.Invoke(reader,null);
    int? layer=null;int? tag=null;
    if(kind=="GameObject") {
      var parsed=Activator.CreateInstance(studio.GetType("AssetStudio.GameObject",true)!,new[]{reader})!;
      var position=readerType.GetProperty("Position")!;var end=Convert.ToInt64(position.GetValue(reader));
      if(physics) {
        // Unity's GameObject reader skips Layer immediately before its aligned
        // UTF-8 name. The current supported 2019–2021 layout has no Tuanjie flag.
        var version=readerType.GetProperty("version")?.GetValue(reader)?.ToString()??"";
        if(version.StartsWith("2019.") || version.StartsWith("2020.") || version.StartsWith("2021.")) {
          var bytes=System.Text.Encoding.UTF8.GetByteCount(Convert.ToString(Field(parsed,"m_Name"))??"");
          var aligned=(4L+bytes+3L)&~3L;position.SetValue(reader,end-aligned-4L);
          layer=Convert.ToInt32(readerType.GetMethod("ReadInt32",Type.EmptyTypes)!.Invoke(reader,null));position.SetValue(reader,end);
        }
      }
      tag=Convert.ToInt32(readerType.GetMethod("ReadUInt16")!.Invoke(reader,null));active=readerType.GetMethod("ReadBoolean")!.Invoke(reader,null);
    } else if(kind is "BoxCollider" or "SphereCollider" or "CapsuleCollider" or "MeshCollider") {
      var record=new Dictionary<string,object?> { ["kind"]=kind,["supported"]=false };
      var version=readerType.GetProperty("version")?.GetValue(reader)?.ToString()??"";
      var size=Convert.ToInt32(Field(reader,"byteSize"));record["unity_version"]=version;record["byte_size"]=size;
      var expected=kind=="BoxCollider"?52:kind=="SphereCollider"?44:kind=="CapsuleCollider"?52:48;
      if((version.StartsWith("2019.") || version.StartsWith("2020.") || version.StartsWith("2021.")) && size==expected) {
        // MeshFilter consumes the version-aware Component header and a PPtr.
        // A Collider's PhysicMaterial uses the same PPtr layout as that Mesh field.
        var component=Activator.CreateInstance(studio.GetType("AssetStudio.MeshFilter",true)!,new[]{reader})!;
        record["game_object"]=Convert.ToString(Field(Field(component,"m_GameObject")!,"m_PathID"));
        object Read(string method)=>readerType.GetMethod(method,Type.EmptyTypes)!.Invoke(reader,null)!;
        float[] Vec()=>new[]{Convert.ToSingle(Read("ReadSingle")),Convert.ToSingle(Read("ReadSingle")),Convert.ToSingle(Read("ReadSingle"))};
        void Align(){var p=readerType.GetProperty("Position")!;p.SetValue(reader,(Convert.ToInt64(p.GetValue(reader))+3L)&~3L);}
        record["trigger"]=Convert.ToBoolean(Read("ReadBoolean"));record["enabled"]=Convert.ToBoolean(Read("ReadBoolean"));Align();
        if(kind=="BoxCollider") {record["size"]=Vec();record["center"]=Vec();}
        else if(kind=="SphereCollider") {record["radius"]=Convert.ToSingle(Read("ReadSingle"));record["center"]=Vec();}
        else if(kind=="CapsuleCollider") {record["radius"]=Convert.ToSingle(Read("ReadSingle"));record["height"]=Convert.ToSingle(Read("ReadSingle"));record["direction"]=Convert.ToInt32(Read("ReadInt32"));record["center"]=Vec();}
        else {record["convex"]=Convert.ToBoolean(Read("ReadBoolean"));Align();record["cooking_options"]=Convert.ToInt32(Read("ReadInt32"));record["mesh"]=new{file_id=Convert.ToInt32(Read("ReadInt32")),path_id=Convert.ToString(Read("ReadInt64"))};}
        record["supported"]=Convert.ToInt64(readerType.GetProperty("Remaining")!.GetValue(reader))==0;
      } else record["reason"]="Unsupported native collider serialization layout";
      records[id]=record;continue;
    } else {
      Activator.CreateInstance(studio.GetType("AssetStudio.MeshFilter",true)!,new[]{reader});
      var position=readerType.GetProperty("Position")!;position.SetValue(reader,Convert.ToInt64(position.GetValue(reader))-12);
      enabled=readerType.GetMethod("ReadBoolean")!.Invoke(reader,null);
    }

    records[id]=new {kind=kind,layer=layer,tag_id=tag,enabled=enabled==null?(bool?)null:Convert.ToBoolean(enabled),active=active==null?(bool?)null:Convert.ToBoolean(active)};
   }
   states[name]=records;
  }
  WriteAtomic(args[2],JsonSerializer.Serialize(states));type.GetMethod("Clear")!.Invoke(manager,null);return;
 }
 var result=new Dictionary<string,string[]>();
 foreach(var file in files){var ft=file!.GetType();var name=(string)ft.GetField("fileName")!.GetValue(file)!;var externals=(System.Collections.IEnumerable)ft.GetField("m_Externals")!.GetValue(file)!;var paths=new List<string>();foreach(var external in externals)paths.Add((string)external!.GetType().GetField("fileName")!.GetValue(external)!);result[name]=paths.ToArray();}
 WriteAtomic(args[2],JsonSerializer.Serialize(result));type.GetMethod("Clear")!.Invoke(manager,null);return;
}
if (args.Length < 2 || args.Length > 3) throw new ArgumentException("SchemaProbe <Managed/Assembly-CSharp.dll> <output evidence directory> [comma-separated additional types]");
var input = Path.GetFullPath(args[0]); var output = Path.GetFullPath(args[1]); Directory.CreateDirectory(output);
var resolver = new DefaultAssemblyResolver(); resolver.AddSearchDirectory(Path.GetDirectoryName(input));
using var assembly = AssemblyDefinition.ReadAssembly(input, new ReaderParameters { AssemblyResolver = resolver });
IEnumerable<TypeDefinition> Types(IEnumerable<TypeDefinition> roots) { foreach (var t in roots) { yield return t; foreach (var child in Types(t.NestedTypes)) yield return child; } }
var types = Types(assembly.MainModule.Types).ToList();
foreach (var name in new[] { "TechType", "BiomeType" }) {
 var t = types.Single(t => t.Name == name && t.IsEnum);
 WriteAtomic(Path.Combine(output, name + ".cs"), "public enum " + name + "\n{\n" + string.Join("\n",t.Fields.Where(f=>f.HasConstant).Select(f=>"    " + f.Name + " = " + Convert.ToInt64(f.Constant) + ",")) + "\n}\n");
}
bool Has(TypeDefinition t, string marker, HashSet<string>? seen=null) { seen ??= new(); if (!seen.Add(t.FullName)) return false; if (t.Name == marker || t.Interfaces.Any(i=>i.InterfaceType.Name == marker)) return true; try { return t.BaseType != null && Has(t.BaseType.Resolve(),marker,seen); } catch { return false; } }
var hierarchy = new Dictionary<string,string[]>();
foreach (var marker in new[] { "IHandTarget", "Pickupable", "Creature", "Plantable", "IObstacle", "Constructable", "Base" }) hierarchy[marker] = types.Where(t=>Has(t,marker)).Select(t=>t.Name).Distinct().OrderBy(n=>n).ToArray();
WriteAtomic(Path.Combine(output,"object-component-hierarchy.json"), JsonSerializer.Serialize(hierarchy));
var settings = new DecompilerSettings { ThrowOnAssemblyResolveErrors = false };
var decompiler = new CSharpDecompiler(input, settings);
WriteAtomic(Path.Combine(output,"hazards-CrashedShipExploder.cs"), decompiler.DecompileTypeAsString(new FullTypeName("CrashedShipExploder")));
var extra = new[] { "CraftData", "CraftTree" }.Concat(args.Length == 3 ? args[2].Split(',', StringSplitOptions.RemoveEmptyEntries) : Array.Empty<string>()).Distinct();
foreach (var name in extra) {
 var type = types.SingleOrDefault(t => t.FullName.Replace('/', '+') == name || t.FullName == name || t.Name == name);
 // CraftTree carries the crafting menus; an assembly without it
 // leaves menu evidence unknown rather than failing the import.
 if (type == null && name == "CraftTree") continue;
 if (type == null) throw new ArgumentException("Game type not found: " + name);
 var safeName = string.Concat(name.Select(c => char.IsLetterOrDigit(c) || c == '_' || c == '.' ? c : '_'));
 WriteAtomic(Path.Combine(output, safeName + ".cs"), decompiler.DecompileTypeAsString(new FullTypeName(type.FullName.Replace('/', '+'))));
}
// Resolve literal encyclopedia grants directly from IL. A bounded straight-line
// argument window avoids matching unrelated strings elsewhere in a method.
var grants = new List<object>();
foreach (var t in types) foreach (var method in t.Methods.Where(m=>m.HasBody)) {
 var il=method.Body.Instructions;
 for(int i=0;i<il.Count;i++) {
  if(il[i].OpCode.Code!=Mono.Cecil.Cil.Code.Ldstr || il[i].Operand is not string entry) continue;
  for(int j=i+1;j<Math.Min(i+7,il.Count);j++) {
   if(il[j].Operand is MethodReference call) {
    if(call.DeclaringType.Name=="PDAEncyclopedia" && call.Name=="Add") grants.Add(new {entry,method=t.FullName+"."+method.Name,source="Assembly-CSharp.dll / "+method.FullName+" / IL_"+il[j].Offset.ToString("x4")});
    break;
   }
   if(il[j].OpCode.FlowControl is Mono.Cecil.Cil.FlowControl.Branch or Mono.Cecil.Cil.FlowControl.Cond_Branch or Mono.Cecil.Cil.FlowControl.Return) break;
  }
 }
}
WriteAtomic(Path.Combine(output,"encyclopedia-code.json"),JsonSerializer.Serialize(new {grants}));
Console.WriteLine("Generated enum, interaction hierarchy, crafting and requested code evidence from selected game.");

uint? headerVersion = null;
foreach (var bindingPath in Directory.EnumerateFiles(Path.GetDirectoryName(input)!, "*.dll")) {
 using var binding = AssemblyDefinition.ReadAssembly(bindingPath);
 var version = binding.MainModule.Types.FirstOrDefault(t => t.FullName == "FMOD.VERSION")?.Fields.FirstOrDefault(f => f.Name == "number" && f.HasConstant);
 if (version != null) { headerVersion = Convert.ToUInt32(version.Constant); break; }
}
if (headerVersion == null) throw new ArgumentException("Selected game has no FMOD binding version.");
WriteAtomic(Path.Combine(output, "fmod-binding.json"), JsonSerializer.Serialize(new { header_version = headerVersion.Value }));
