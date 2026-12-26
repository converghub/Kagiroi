#!/usr/bin/env python3
"""Bind compiled Cocoa ops, original Metal APIs and both owned Blocks."""
from pathlib import Path
import importlib.util, json, struct
HERE=Path(__file__).resolve().parent
def load(name,path):
    spec=importlib.util.spec_from_file_location(name,path)
    module=importlib.util.module_from_spec(spec);spec.loader.exec_module(module);return module
native=load('cocoa_actual_object',HERE/'verify-cocoa-object.py')
build=native.build
def require(ok,reason):
    if not ok: raise ValueError(reason)
def compiled(data):
    def read(fmt,at):
        require(0<=at<=len(data)-struct.calcsize(fmt),'present_object_truncated')
        return struct.unpack_from(fmt,data,at)
    magic,cpu,_,kind,count,size,_,_=read('<8I',0)
    require(magic==0xfeedfacf and cpu==0x100000c and kind==1,'present_arm64_object_required')
    sections=[];symtab=None;at=32
    for _ in range(count):
        cmd,length=read('<II',at);require(length>=8 and at+length<=32+size,'present_command_bounds')
        if cmd==0x19:
            n=read('<I',at+64)[0];require(length==72+80*n,'present_sections_bounds')
            sections.extend(read('<16s16sQQ8I',at+72+80*i) for i in range(n))
        elif cmd==2:
            require(symtab is None,'present_symtab_duplicate');symtab=read('<6I',at)
        at+=length
    require(at==32+size and symtab is not None,'present_symtab_missing')
    _,_,so,names,stro,strbytes=symtab;require(names<=100000,'present_symbols_bound')
    symbols=[]
    for i in range(names):
        no,typ,sec,_,value=read('<IBBHQ',so+16*i)
        require(no<strbytes and stro+strbytes<=len(data),'present_name_bounds')
        end=data.find(b'\0',stro+no,stro+strbytes);require(end>=stro+no,'present_name_unterminated')
        symbols.append((data[stro+no:end].decode('utf-8'),typ,sec,value))
    def function(name):
        rows=[p for p in symbols if p[0]==name and not p[1]&0xe0]
        require(len(rows)==1 and rows[0][1]&0xe==0xe,'present_function_missing:'+name)
        p=rows[0];require(1<=p[2]<=len(sections),'present_function_section_bounds')
        sec=sections[p[2]-1];require(sec[0].rstrip(b'\0')==b'__text','present_function_not_text')
        ends=[s[3] for s in symbols if not s[1]&0xe0 and s[1]&0xe==0xe and s[2]==p[2]
              and s[3]>p[3] and s[0].startswith(('_','-','+'))]
        end=min(ends,default=sec[2]+sec[3]);require(sec[2]<=p[3]<end<=sec[2]+sec[3],'present_function_bounds')
        calls=[]
        for i in range(sec[7]):
            address,raw=read('<II',sec[6]+8*i)
            if p[3]-sec[2]<=address<end-sec[2] and (raw>>27)&1:
                index=raw&0xffffff;require(index<len(symbols),'present_relocation_symbol_bounds')
                calls.append({'symbol':symbols[index][0],'address':sec[2]+address,'type':raw>>28,
                              'width':1<<((raw>>25)&3),'external':True})
        direct=[]
        for address in range(p[3],end,4):
            ins=read('<I',sec[4]+address-sec[2])[0]
            if ins&0xfc000000==0x94000000:
                delta=ins&0x3ffffff
                if delta&0x2000000: delta-=0x4000000
                direct.append({'address':address,'target':address+delta*4})
        return {'name':name,'start':p[3],'end':end,'imports':calls,'direct_bl':direct}
    method=function('-[QemuCocoaView drawFrame:]')
    # v16's longer drawFrame outlines the shared handler installer. Require
    # its exact branch relocation and defined callee; no count-only fallback.
    installer=function('_cocoa_present_install_handlers')
    installer_calls=[p for p in method['imports'] if p['symbol']==installer['name']]
    require(len(installer_calls)==1 and installer_calls[0]['type']==2 and
            installer_calls[0]['width']==4,'present_installer_call_missing')
    content_completed=[p for p in method['imports']
                       if p['symbol']=='_objc_msgSend$addCompletedHandler:']
    require(len(content_completed)==1 and content_completed[0]['type']==2 and
            content_completed[0]['width']==4,'present_content_completion_missing')
    original=[]
    for selector in ('addCompletedHandler:','addPresentedHandler:'):
        found=[p for p in installer['imports'] if p['symbol']=='_objc_msgSend$'+selector]
        require(len(found)==1 and found[0]['type']==2 and found[0]['width']==4,
                'present_original_api_missing:'+selector)
        original.append(found[0])
    require(original[0]['address']<original[1]['address'],'present_handler_api_order_changed')
    caller_present=[]
    for selector in ('presentDrawable:','commit'):
        found=[p for p in method['imports'] if p['symbol']=='_objc_msgSend$'+selector]
        require(len(found)==1 and found[0]['type']==2 and found[0]['width']==4,
                'present_original_api_missing:'+selector)
        caller_present.append(found[0])
    require(installer_calls[0]['address']<caller_present[0]['address']<caller_present[1]['address'],
            'present_original_api_order_changed')
    # Bind the same integer-read encoder exercised by the actual GPU corpus.
    encoder=function('_cocoa_metal_scanout_encode')
    encoder_calls=[p for p in method['imports'] if p['symbol']==encoder['name']]
    require(len(encoder_calls)==1 and encoder_calls[0]['type']==2 and
            encoder_calls[0]['width']==4,'present_shared_encoder_call_missing')
    render_calls=[]
    for selector in ('renderCommandEncoderWithDescriptor:','setRenderPipelineState:',
                     'setViewport:','setFragmentTexture:atIndex:',
                     'setFragmentBytes:length:atIndex:',
                     'drawPrimitives:vertexStart:vertexCount:','endEncoding'):
        found=[p for p in encoder['imports'] if p['symbol']=='_objc_msgSend$'+selector]
        require(len(found)==1 and found[0]['type']==2 and found[0]['width']==4,
                'present_shared_render_api_missing:'+selector)
        render_calls.append(found[0])
    require([p['address'] for p in render_calls]==sorted(p['address'] for p in render_calls),
            'present_shared_render_api_order_changed')
    collectors=[function('_cocoa_present_on_completed'),function('_cocoa_present_on_presented')]
    blocks=[function(p[0]) for p in symbols if p[0].startswith('___cocoa_present_install_handlers_block_invoke') and not p[1]&0xe0]
    require(len(blocks)==2,'present_owned_blocks_missing')
    startup=function('-[QemuCocoaAppController orderStartupWindowOnce]')
    startup_calls=[]
    for selector in ('makeKeyAndOrderFront:', 'orderFrontRegardless'):
        found=[p for p in startup['imports'] if p['symbol']=='_objc_msgSend$'+selector]
        require(len(found)==1 and found[0]['type']==2 and found[0]['width']==4,
                'startup_'+selector+'_call_missing')
        startup_calls.append(found[0])
    require(startup_calls[0]['address']<startup_calls[1]['address'],
            'startup_front_order_changed')
    launch=function('-[QemuCocoaAppController applicationDidFinishLaunching:]')
    launch_calls=[]
    for selector in ('orderStartupWindowOnce','activate'):
        found=[p for p in launch['imports'] if p['symbol']=='_objc_msgSend$'+selector]
        require(len(found)==1 and found[0]['type']==2 and found[0]['width']==4,
                'startup_launch_'+selector+'_call_missing')
        launch_calls.append(found[0])
    require(launch_calls[0]['address']<launch_calls[1]['address'],
            'startup_front_must_precede_best_effort_activation')
    # These Blocks call captured function pointers. Defined compiled collectors,
    # invoke bodies and the original API calls are static observations; actual
    # captured-pointer wiring/lifetime is exercised by the production Blocks
    # ASan fixture and must also close through same-run live callback records.
    return {'draw_frame':method,'original_api_calls':original+caller_present,'handler_installer':installer,
            'installer_branch_call':installer_calls[0],'content_completion_call':content_completed[0],
            'shared_scanout_encoder':encoder,'encoder_branch_call':encoder_calls[0],
            'shared_render_api_calls':render_calls,'collectors':collectors,'owned_blocks':blocks,
            'startup_method':startup,'startup_front_calls':startup_calls,
            'startup_launch_method':launch,'startup_launch_calls':launch_calls,
            'startup_calls_are_not_actual_visibility_proof':True,
            'collector_direct_call_proven':False,
            'captured_pointer_wiring_requires_shared_fixture_and_live_callback':True}
def binding(data):
    return {'flush_ops':native.macho_binding(data,'_cocoa_gl_observe_flush',72),
            'query_ops':native.macho_binding(data,'_cocoa_gl_window_present',80),
            'window_content_query_ops':native.macho_binding(data,'_cocoa_gl_window_content',88),
            'window_content_capture_ops':native.macho_binding(data,'_cocoa_gl_capture_window_content',96),
            'metal_blocks':compiled(data)}
def main():
    build.validate();directory=build.OUT/'build/qemu';source=build.OUT/'sources/qemu/ui/cocoa.m'
    config_path=directory/'config-host.h';commands_path=directory/'compile_commands.json'
    config=config_path.read_text();native.configuration(config)
    definitions={p.split()[1] for p in config.splitlines() if p.startswith('#define ') and len(p.split())>=2}
    require({'CONFIG_COCOA','CONFIG_OPENGL','CONFIG_EGL','CONFIG_METAL'}<=definitions,'present_actual_metal_configuration_missing')
    entries=[p for p in json.loads(commands_path.read_text()) if (directory/p['file']).resolve()==source]
    require(len(entries)==1,'present_compile_entry_missing');native.compilation(entries[0],source,directory)
    object_path=directory/entries[0]['output'];data=object_path.read_bytes();result=binding(data)
    rejected=[]
    try: binding(data[:32])
    except ValueError as error: rejected.append({'case':'truncated_object','reason':str(error)})
    else: raise ValueError('present_negative_control_admitted:truncated_object')
    changed=bytearray(data);r=result['flush_ops'];struct.pack_into('<I',changed,r['relocation_file_offset']+4,r['relocation_word']^1)
    try: binding(changed)
    except ValueError as error: rejected.append({'case':'wrong_flush_ops_target','reason':str(error)})
    else: raise ValueError('present_wrong_ops_target_admitted')
    # An object without one of these is QEMU before the patch that added it
    # (0011 for the first three, 0018 for the last) and is refused for that name.
    for name,reason in (('_cocoa_gl_observe_flush','cocoa_symbol_missing_or_duplicate:_cocoa_gl_observe_flush'),
                        ('_cocoa_present_install_handlers','present_function_missing:_cocoa_present_install_handlers'),
                        ('_objc_msgSend$addPresentedHandler:','present_original_api_missing:addPresentedHandler:'),
                        ('_objc_msgSend$orderFrontRegardless','startup_orderFrontRegardless_call_missing')):
        try: binding(native.renamed(data,name,'_absent'))
        except ValueError as error:
            require(str(error)==reason,'present_control_other_reason:'+name)
            rejected.append({'case':'missing_'+name,'reason':reason})
        else: raise ValueError('present_missing_api_admitted:'+name)
    build.validate()
    paths=[source,config_path,commands_path,object_path,build.OUT/'sources/qemu/include/ui/console.h',
           build.OUT/'sources/qemu/include/ui/cocoa-window-present.h',build.OUT/'sources/qemu/ui/cocoa-window-present-blocks.h',
           build.OUT/'sources/qemu/include/ui/cocoa-window-content.h',build.OUT/'sources/qemu/ui/cocoa-window-content-capture.h',
           build.OUT/'sources/qemu/ui/cocoa-window-content-image.h',build.OUT/'sources/qemu/include/ui/cocoa-guest-viewport.h',
           build.OUT/'sources/qemu/ui/cocoa-metal-scanout.h',Path(__file__)]
    record={'schema':'kagiroi.cocoa_window_present_actual_object_binding.v1','compile_entry':entries[0],
            'binding':result,'negative_controls':rejected,'files':{str(p.relative_to(build.ROOT)):build.sha(p) for p in paths},
            'actual_os_presentation_observed':False,'guest_started':False,'acceptance_eligible':False,'release_proof':False,'direct_merge':False}
    with (build.OUT/'present-object-binding.json').open('x') as f: json.dump(record,f,indent=2);f.write('\n')
    print(json.dumps({'compiled_ops_and_blocks_bound':True,'negative_controls':len(rejected)}))
if __name__=='__main__':main()
