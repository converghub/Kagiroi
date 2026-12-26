# Loaded only by the disconnected Files exercise. Both names must disappear
# before the first read, including the one used to obtain the measurements.
def lx_open(tag):
 path='/tmp/kagiroi-lx-'+tag
 raw=os.open(path,os.O_CREAT|os.O_EXCL|os.O_RDWR,0o600)
 log=os.open(path+'.reads',os.O_RDONLY)
 os.unlink(path)
 os.unlink(path+'.reads')
 info=os.fstat(raw)
 if info.st_nlink or os.fstat(log).st_nlink:sys.exit(41)
 data=b''.join(tag.encode()*3+bytes([n])*16 for n in range(8))
 if os.write(raw,data)!=512 or os.lseek(raw,0,0)!=0:sys.exit(42)
 return raw,log,info.st_ino,data

def lx_read(state,g):
 raw,log,inode,data=state
 for n in (g*2,g*2+1):
  if os.read(raw,64)!=data[n*64:n*64+64]:sys.exit(43)
  pos=os.lseek(raw,0,1)
  info=os.fstat(raw)
  if info.st_nlink or info.st_ino!=inode or pos!=64*(n+1):sys.exit(44)
  receipt=os.read(log,160)
  if len(receipt)!=160 or receipt[:4]!=b'LX01':sys.exit(45)
  print('lx',raw,pos,inode,receipt.hex(),flush=True)
 if g==3:
  if os.read(raw,1) or os.read(log,1):sys.exit(46)
  os.close(raw)
  os.close(log)
