/* Freestanding Linux/AArch64 socket ABI fixture for an isolated QEMU guest.
 * Its only network destination is the fixed host-side loopback fixture.
 * Source builds with clang --target=aarch64-linux-gnu, without a dynamic loader. */
#include "socket_fixture.h"
static int readable_apis(int fd) {
    struct pollfd poll={fd,1,0};
    struct timespec64 timeout={4,0};
    if(S4(NR_PPOLL,&poll,1,&timeout,0)!=1 || !(poll.returned&1))return 1;
    if(fd<0 || fd>=64)return 2;
    word readset=1ul<<fd;
    timeout=(struct timespec64){1,0};
    if(call(NR_PSELECT6,fd+1,(long)&readset,0,0,(long)&timeout,0)!=1 || !readset)return 3;
    int ep=S1(NR_EPOLL_CREATE1,0);
    if(ep<0)return 4;
    struct ep_event event={1,42};
    int ok=S4(NR_EPOLL_CTL,ep,1,fd,&event)==0 &&
        call(NR_EPOLL_PWAIT,ep,(long)&event,1,1000,0,0)==1 &&
        (event.events&1) && event.key==42;
    closefd(ep);
    return ok?0:5;
}
static int views(int fd) {
    int r=readable_apis(fd);
    if(r)return r;
    byte out[13]={0};
    int available=-1;
    if(S4(NR_RECVFROM,fd,out,1,2)!=1 || out[0]!='a')return 6;
    int d=S1(NR_DUP,fd);
    if(d<0)return 7;
    r=S3(NR_IOCTL,d,0x541b,&available);
    int count=readfd(d,out,3);
    closefd(d);
    if(r!=0 || available!=12 || count!=3)return 8;
    struct iovec iov[2]={{out+3,3},{out+6,6}};
    struct msghdr msg={.iov=iov,.iovlen=2};
    if(S3(NR_RECVMSG,fd,&msg,0)!=9)return 9;
    for(int i=0;i<12;i++)if(out[i]!=(byte)('a'+i))return 10;
    if(readfd(fd,out,1)!=0 || S3(NR_IOCTL,fd,0x541b,&available)!=0 || available!=0)return 11;
    return 0;
}
/* Linux/AArch64 getsockopt. The peer stays connected while taking both
 * the full and deliberately truncated view of the same open description. */
static int transport_info(int fd) {
    const long getsockopt_nr = 209;
    byte info[104] = {0};
    byte ready;
    if (readfd(fd, &ready, 1) != 1 || ready != 'i') return 1;
    int duplicate = S1(NR_DUP, fd);
    if (duplicate < 0) return 2;
    unsigned length = sizeof(info);
    long result = call(getsockopt_nr, duplicate, 6, 11, (long)info, (long)&length, 0);
    closefd(duplicate);
    if (result || length < 72 || length > sizeof(info) || info[0] != 1) return 3;
    if (!(info[68] | info[69] | info[70] | info[71])) return 4;
    byte short_info[2] = {99, 99};
    length = 1;
    result = call(getsockopt_nr, fd, 6, 11, (long)short_info, (long)&length, 0);
    if (result || length != 1 || short_info[0] != 1 || short_info[1] != 99) return 5;
    length = 0;
    if (call(getsockopt_nr, fd, 6, 11, 0, (long)&length, 0) || length) return 6;
    return 0;
}
static int reset_case(int fd) {
    byte out[4];
    if(S4(NR_RECVFROM,fd,out,1,2)!=1 || writefd(fd,"k",1)!=1)return 1;
    sleep_ms(500);
    if(readfd(fd,out,4)!=4 || out[0]!='w' || out[3]!='z')return 2;
    if(readfd(fd,out,1)!=-104)return 3;
    return readfd(fd,out,1)==0?0:4;
}
static int fork_case(int fd) {
    byte out[2];
    if(S4(NR_RECVFROM,fd,out,1,2)!=1)return 1;
    int pid=S2(NR_CLONE,17,0),status=0;
    if(pid==0)exit_child(readfd(fd,out,2)==2 && out[0]=='f' && out[1]=='o'?0:1);
    if(pid<0 || wait_status(pid,&status) || status)return 2;
    return readfd(fd,out,2)==2 && out[0]=='r' && out[1]=='k'?0:3;
}
/* A shared-FD reader uses a Linux thread. The parent watches the child's
 * result pipe and clear-child-tid before releasing the child's stack. */
__attribute__((noreturn,used)) void read_worker(long fd,long result_fd) {
    byte b, code;
    if(writefd(result_fd,"r",1)!=1)exit_child(1);
    code=readfd(fd,&b,1)==-9?0:1;
    writefd(result_fd,&code,1);
    exit_child(0);
}
extern long start_worker(long flags,void *stack,int *parent_tid,word tls,int *child_tid);
__asm__(".text\n.global start_worker\n.type start_worker,%function\n"
        "start_worker:\n mov x8,#220\n svc #0\n cbnz x0,1f\n"
        " ldp x0,x1,[sp]\n b read_worker\n1: ret\n");

static int thread_close(int fd) {
    const unsigned bytes=16384;
    long mapping=call(NR_MMAP,0,bytes,3,0x22,-1,0);
    if(mapping<0){closefd(fd);return 10;}
    int pipe[2],tid=0;
    if(S2(NR_PIPE2,pipe,0)!=0){S2(NR_MUNMAP,mapping,bytes);closefd(fd);return 11;}
    long *args=(long*)(mapping+bytes)-2;
    args[0]=fd;args[1]=pipe[1];
    /* CLONE_VM|FS|FILES|SIGHAND|THREAD|SYSVSEM|PARENT_SETTID|CHILD_CLEARTID */
    long worker=start_worker(0x350f00,args,&tid,0,&tid);
    int result=12;
    if(worker>0){
        byte token=0;
        if(readfd(pipe[0],&token,1)==1 && token=='r'){
            sleep_ms(150);closefd(fd);fd=-1;
            struct timespec64 t={4,0};struct pollfd ready={pipe[0],1,0};
            result=S4(NR_PPOLL,&ready,1,&t,0)==1 && readfd(pipe[0],&token,1)==1 && token==0?0:13;
        }
        for(int i=0;i<60 && __atomic_load_n(&tid,__ATOMIC_ACQUIRE)!=0;i++)sleep_ms(20);
    }
    if(fd>=0)closefd(fd);
    if(__atomic_load_n(&tid,__ATOMIC_ACQUIRE)==0)S2(NR_MUNMAP,mapping,bytes);
    else result=14;
    closefd(pipe[0]);closefd(pipe[1]);
    return result;
}
static int killed_reader(int fd) {
    int pipe[2],status=0;
    if(S2(NR_PIPE2,pipe,0)!=0)return 1;
    int pid=S2(NR_CLONE,17,0);
    byte b;
    if(pid==0) {
        if(writefd(pipe[1],"r",1)!=1)exit_child(3);
        long n=readfd(fd,&b,1);
        exit_child(n==-9?0:4);
    }
    if(pid<0) {closefd(pipe[0]);closefd(pipe[1]);closefd(fd);return 2;}
    int sync=readfd(pipe[0],&b,1)==1;
    sleep_ms(150);
    closefd(fd);
    S2(NR_KILL,pid,9);
    int waited=wait_status(pid,&status);
    closefd(pipe[0]);closefd(pipe[1]);
    if(!sync || waited)return 3;
    return (status&127)==9?0:4;
}
static int slow_reader(int fd) {
    byte data[4096];
    unsigned pos=0;
    sleep_ms(3500);
    for(;;) {
        long n=readfd(fd,data,sizeof data);
        if(n==0)break;
        if(n<0)return 1;
        for(long i=0;i<n;i++,pos++)if(data[i]!=(byte)pos)return 2;
    }
    return pos==196608?0:3;
}
/* Report the actual high-water mark and largest read even for an unscaled
 * peer, so the host can distinguish a working fallback from negotiated growth. */
static int receive_growth(int fd) {
    const unsigned capacity = 1024 * 1024;
    const unsigned chunk = 128 * 1024;
    const unsigned expected = capacity + capacity / 2 + 37;
    long map = call(NR_MMAP, 0, chunk, 3, 0x22, -1, 0);
    if (map < 0) return 1;
    byte *data = (byte *)map;
    u32 stats[3] = {0};
    int error = 0;
    for (unsigned i = 0; i < 100; i++) {
        int queued = 0;
        if (S3(NR_IOCTL, fd, 0x541b, &queued) || queued < 0) { error = 2; break; }
        if ((unsigned)queued > stats[0]) stats[0] = queued;
        if (stats[0] >= capacity) break;
        sleep_ms(35);
    }
    while (!error) {
        long n = readfd(fd, data, chunk);
        if (!n) break;
        if (n < 0 || (unsigned)n > expected - stats[2]) { error = 3; break; }
        if ((unsigned)n > stats[1]) stats[1] = n;
        for (long i = 0; i < n; i++) {
            unsigned pos = stats[2]++;
            if (data[i] != (byte)(pos ^ (pos >> 8) ^ (pos >> 16))) { error = 4; break; }
        }
    }
    if (!error && stats[2] != expected) error = 5;
    if (!error && writefd(fd, stats, sizeof stats) != sizeof stats) error = 6;
    S2(NR_MUNMAP, map, chunk);
    return error;
}
static int simultaneous(void) {
    int fds[32],opened=0,result=0;
    for(;opened<32;opened++){
        int fd=channel('N');
        if(fd<0){result=64+opened;break;}
        fds[opened]=fd;byte id=opened;
        if(writefd(fd,&id,1)!=1){opened++;result=2;break;}
    }
    if(opened==32)for(int i=0;i<32;i++){
        byte b;
        if(readfd(fds[i],&b,1)!=1 || b!=i){result=3;break;}
    }
    while(opened)closefd(fds[--opened]);
    return result;
}
/* Both endpoints are in the guest. Complete the browser-to-listener direction
 * before accept, then reply on the independently installed accepted fd. */
static int loopback_callback(void) {
    static const byte address[16]={2,0,0x05,0xaf,127,0,0,1};
    int listener=S3(NR_SOCKET,2,1,6),client=-1,server=-1,alias=-1,code=1;
    if(listener<0 || S3(NR_BIND,listener,address,sizeof address) || S2(NR_LISTEN,listener,2))goto done;
    client=S3(NR_SOCKET,2,1,6);
    if(client<0 || S3(NR_CONNECT,client,address,sizeof address)){code=2;goto done;}
    alias=S1(NR_DUP,client);
    if(alias<0 || writefd(alias,"abcdefghijkl",12)!=12 || S2(NR_SHUTDOWN,alias,1)){code=3;goto done;}
    closefd(alias);alias=-1;
    server=S4(NR_ACCEPT4,listener,0,0,0);
    if(server<0){code=4;goto done;}
    closefd(listener);listener=-1;
    code=views(server);
    if(code){code+=10;goto done;}
    if(writefd(server,"fork",4)!=4 || S2(NR_SHUTDOWN,server,1)){code=24;goto done;}
    code=fork_case(client);
    if(code){code+=25;goto done;}
    byte b;
    if(readfd(client,&b,1)!=0)code=31;
done:
    if(alias>=0)closefd(alias);
    if(server>=0)closefd(server);
    if(client>=0)closefd(client);
    if(listener>=0)closefd(listener);
    return code;
}
struct fixture_linger { int on, seconds; };
static long set_linger(int fd, int on, int seconds) {
    struct fixture_linger opt={on,seconds};
    return call(208,fd,1,13,(long)&opt,sizeof opt,0);
}
static int has_linger(int fd,int enabled,int seconds) {
    struct fixture_linger opt={-1,-1};
    int size=sizeof opt;
    return !call(209,fd,1,13,(long)&opt,(long)&size,0) &&
           size==sizeof opt && opt.on==enabled && opt.seconds==seconds;
}
static long now_ms(void) {
    struct timespec64 t;
    if(S2(113,1,&t))return -1;
    return t.seconds*1000+t.nanoseconds/1000000;
}
static int local_linger_pair(int listener, const byte *address, int *last) {
    int client=S3(NR_SOCKET,2,1,6);
    if(client<0 || S3(NR_CONNECT,client,address,16))return -1;
    *last=S4(NR_ACCEPT4,listener,0,0,0);
    if(*last<0){closefd(client);return -1;}
    return client;
}
static int linger_case(void) {
    static const byte address[16]={2,0,0x05,0xaf,127,0,0,1};
    byte data[2048],seen;
    int srv=-1,client=-1,alias=-1,wire=-1,code=1;
    int listener=S3(NR_SOCKET,2,1,6);
    if(listener<0 || set_linger(listener,2,3) || !has_linger(listener,1,3) ||
       S3(NR_BIND,listener,address,sizeof address) || S2(NR_LISTEN,listener,2))goto done;
    if((client=local_linger_pair(listener,address,&srv))<0 || !has_linger(srv,1,3)){code=2;goto done;}
    if((alias=S1(NR_DUP,client))<0 || set_linger(alias,1,0) || !has_linger(client,1,0)){code=3;goto done;}
    closefd(alias);alias=-1;
    if(writefd(client,"123",3)!=3 || S4(NR_RECVFROM,srv,&seen,1,2)!=1){code=4;goto done;}
    if(S1(NR_CLOSE,client)){code=5;goto done;}client=-1;
    if(readfd(srv,data,3)!=3 || data[0]!='1' || data[2]!='3' ||
       readfd(srv,&seen,1)!=-104 || readfd(srv,&seen,1)!=0){code=6;goto done;}
    closefd(srv);srv=-1;
    if((client=local_linger_pair(listener,address,&srv))<0 || set_linger(client,1,1)){code=7;goto done;}
    for(int i=0;i<sizeof data;i++)data[i]=(byte)i;
    unsigned total=0;
    for(int tries=0;tries<512 && total<98304;tries++){
        long n=S4(NR_SENDTO,client,data,sizeof data,64);
        if(n==-11){sleep_ms(4);continue;}
        if(n<=0 || n>sizeof data){code=8;goto done;}
        total+=n;
    }
    if(total<98304){code=9;goto done;}
    long before=now_ms();
    if(S1(NR_CLOSE,client)){code=10;goto done;}client=-1;
    if(before<0 || now_ms()-before<800){code=11;goto done;}
    unsigned got=0;
    for(;;){
        long n=readfd(srv,data,sizeof data);
        if(n<0 || got+(unsigned)n>total){code=12;goto done;}
        if(!n)break;
        got+=n;
    }
    if(got!=total){code=13;goto done;}
    wire=channel('G');
    if(wire<0 || readfd(wire,&seen,1)!=1 || seen!='k' || set_linger(wire,1,0) ||
       S1(NR_CLOSE,wire)){code=14;goto done;}
    wire=-1; code=0;
done:
    if(wire>=0)closefd(wire);
    if(alias>=0)closefd(alias);
    if(client>=0)closefd(client);
    if(srv>=0)closefd(srv);
    if(listener>=0)closefd(listener);
    return code;
}
/* Bind one UDP socket explicitly and let the first send bind the other.
 * The peer also serves a fixed DNS question on this isolated UDP port. */
static int datagram_case(void) {
    const byte peer[16]={2,0,0x95,0x1e,10,0,2,2};
    const byte any[16]={2,0};
    const byte dns[]={0x71,0x03,1,0,0,1,0,0,0,0,0,0,1,'a',4,'t','e','s','t',0,0,1,0,1};
    byte buf[64],source[16],head[2],tail[3]; int src_size=sizeof source,avail=0;
    int a=S3(NR_SOCKET,2,2,17),b=S3(NR_SOCKET,2,2,17),alias=-1,code=1;
    if(a<0 || b<0 || S3(NR_BIND,b,any,16))goto done;
    if(call(NR_SENDTO,a,(long)"A",1,0,(long)peer,16)!=1 ||
       call(NR_SENDTO,b,(long)"B",1,0,(long)peer,16)!=1){code=2;goto done;}
    if(call(NR_RECVFROM,a,(long)buf,1,34,(long)source,(long)&src_size)!=1200 ||
       buf[0]!=0 || src_size!=16 || source[0]!=2 || source[2]!=peer[2] || source[3]!=peer[3]){code=3;goto done;}
    if(S4(NR_RECVFROM,b,buf,1,2)!=1 || buf[0]!='b'){code=4;goto done;}
    struct pollfd p[2]={{a,1,0},{b,1,0}}; struct timespec64 timeout={1,0};
    if(S4(NR_PPOLL,p,2,&timeout,0)!=2 || !(p[0].returned&1) || !(p[1].returned&1)){code=5;goto done;}
    if((alias=S1(NR_DUP,a))<0 || S3(NR_IOCTL,alias,0x541b,&avail) || avail!=1200){code=6;goto done;}
    src_size=16;
    if(call(NR_RECVFROM,alias,(long)buf,1,0,1,(long)&src_size)!=-14 ||
       S3(NR_IOCTL,a,0x541b,&avail) || avail!=1200){code=7;goto done;}
    struct iovec vec[2]={{head,2},{tail,3}};
    struct msghdr msg={.name=source,.namelen=sizeof source,.iov=vec,.iovlen=2};
    if(S3(NR_RECVMSG,alias,&msg,0)!=5 || !(msg.flags&32) || msg.namelen!=16 ||
       head[0]!=0 || head[1]!=1 || tail[0]!=2 || tail[1]!=3 || tail[2]!=4){code=8;goto done;}
    if(S3(NR_IOCTL,a,0x541b,&avail) || avail!=0 || readfd(a,buf,0)!=0 ||
       S4(NR_RECVFROM,a,buf,0,0)!=0 || S4(NR_RECVFROM,a,buf,sizeof buf,0)!=1 || buf[0]!='z'){code=9;goto done;}
    int status=0,pid=S2(NR_CLONE,17,0);
    if(pid==0)exit_child(readfd(b,buf,3)==3 && buf[0]=='b' && buf[2]=='d'?0:1);
    if(pid<0 || wait_status(pid,&status) || status || S4(NR_RECVFROM,b,buf,1,64)!=-11){code=10;goto done;}
    if(call(NR_SENDTO,b,(long)dns,sizeof dns,0,(long)peer,16)!=sizeof dns ||
       readfd(b,buf,sizeof buf)!=sizeof dns+16 || buf[0]!=dns[0] || buf[1]!=dns[1] ||
       !(buf[2]&0x80) || buf[7]!=1 || buf[sizeof dns+15]!=1){code=11;goto done;}
    code=0;
done:
    if(alias>=0)closefd(alias);
    if(a>=0)closefd(a);
    if(b>=0)closefd(b);
    return code;
}
static int datagram6_case(void) {
    const byte loop[28]={[0]=10,[2]=0x39,[3]=0x91,[23]=1};
    byte source[28]={0},own[28]={0},buf[4];
    int server=S3(NR_SOCKET,10,2,17),client=S3(NR_SOCKET,10,2,17),len=28,code=1;
    if(server<0 || client<0 || S3(NR_BIND,server,loop,28))goto done;
    if(call(NR_SENDTO,client,(long)"ipv6",4,0,(long)loop,28)!=4 ||
       call(NR_RECVFROM,server,(long)buf,4,0,(long)source,(long)&len)!=4 ||
       len!=28 || source[0]!=10 || source[23]!=1 || buf[3]!='6'){code=2;goto done;}
    len=28;
    if(S3(204,client,own,&len)!=0 || len!=28 || own[0]!=10 ||
       own[2]!=source[2] || own[3]!=source[3]){code=3;goto done;}
    if(S3(NR_CONNECT,server,source,28) || writefd(server,"ok",2)!=2 ||
       readfd(client,buf,2)!=2 || buf[0]!='o' || buf[1]!='k'){code=4;goto done;}
    len=28;
    if(S3(205,server,own,&len) || len!=28 || own[23]!=1 ||
       own[2]!=source[2] || own[3]!=source[3]){code=5;goto done;}
    code=0;
done:
    if(client>=0)closefd(client);
    if(server>=0)closefd(server);
    return code;
}
/* One unauthenticated, fixed loopback timing session. The receiver gets
 * operation results and durations from CNTVCT_EL0, never addresses or data. */
struct control_measurement {
    word hz, ticks[5];
    long status[5];
};
static word counter(void) {
    word n;
    __asm__ volatile("isb; mrs %0,cntvct_el0" : "=r"(n) :: "memory");
    return n;
}
static int control_timings(void) {
    static const byte bind_addr[16]={2,0,0,0,127,0,0,1};
    static const byte remote[16]={2,0,0x95,0x1e,10,0,2,2};
    int observer=channel('M');
    if(observer<0)return 1;
    int code=0;
    for(int i=0;i<6;i++) {
        struct control_measurement m={0};
        __asm__ volatile("mrs %0,cntfrq_el0" : "=r"(m.hz));
        word start=counter();
        int bound=S3(NR_SOCKET,2,1,6);
        m.ticks[0]=counter()-start; m.status[0]=bound<0?bound:0;
        if(bound<0){code=2;break;}
        int on=1;
        start=counter();
        m.status[1]=call(208,bound,1,2,(long)&on,sizeof on,0); /* SO_REUSEADDR */
        m.ticks[1]=counter()-start;
        start=counter();m.status[2]=S3(NR_BIND,bound,bind_addr,sizeof bind_addr);
        m.ticks[2]=counter()-start;
        closefd(bound);
        int fd=S3(NR_SOCKET,2,1,6);
        if(fd<0){code=3;break;}
        start=counter();m.status[3]=S3(NR_CONNECT,fd,remote,sizeof remote);
        m.ticks[3]=counter()-start;
        byte echo=0;
        if(!m.status[3] && (writefd(fd,"y",1)!=1 || readfd(fd,&echo,1)!=1 || echo!='y')) {
            closefd(fd);code=4;break;
        }
        start=counter();m.status[4]=S1(NR_CLOSE,fd);m.ticks[4]=counter()-start;
        if(writefd(observer,&m,sizeof m)!=sizeof m){code=5;break;}
        for(int j=0;j<5;j++)if(m.status[j])code=6+j;
        if(code)break;
    }
    closefd(observer);
    return code;
}
void _start(void) {
    const char *cases="Y6LGPFRWKIZMNA";
    int failures=0;
    for(const char *test=cases;*test;test++){
        byte op=*test;
        int code;
        if(op=='Y')code=datagram_case();
        else if(op=='6')code=datagram6_case();
        else if(op=='M')code=control_timings();
        else if(op=='L')code=loopback_callback();
        else if(op=='G')code=linger_case();
        else if(op=='N')code=simultaneous();
        else {
            int fd=channel(op);
            if(fd<0)code=-fd;
            else{
                if(op=='P')code=views(fd);
                else if(op=='F')code=fork_case(fd);
                else if(op=='R')code=reset_case(fd);
                else if(op=='Z')code=slow_reader(fd);
                else if(op=='A')code=receive_growth(fd);
                else if(op=='I')code=transport_info(fd);
                else if(op=='W')code=thread_close(fd);
                else code=killed_reader(fd);
                if(op!='W' && op!='K')closefd(fd);
            }
        }
        if(code)failures++;
        record(op,code);
        sleep_ms(300);
    }
    writefd(1,failures?"failed\n":"passed\n",7);
    S1(NR_EXIT_GROUP,failures);
    __builtin_unreachable();
}
