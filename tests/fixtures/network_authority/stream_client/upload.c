/* Freestanding Linux/AArch64 upload ABI fixture for an isolated QEMU guest.
 * Its only network destination is the fixed host-side loopback fixture.
 * Source builds with clang --target=aarch64-linux-gnu, without a dynamic loader. */
#include "socket_fixture.h"

/* Each byte is its absolute stream offset modulo 256, including across short
 * writes or a file description shared with a child. */
static long send_block(int fd, byte *src, int n, int method) {
    if(method==0)return writefd(fd,src,n);
    if(method==1)return S3(NR_SENDTO,fd,src,n);
    struct iovec v[2]={{src,n/3},{src+n/3,n-n/3}};
    if(method==2)return S3(NR_WRITEV,fd,v,2);
    struct msghdr msg={.iov=v,.iovlen=2};
    return S3(NR_SENDMSG,fd,&msg,0);
}
/* Fixed diagnostic tuple. Offsets and return values describe only this synthetic
 * upload. The peer cannot choose an address, payload or operation. */
struct poll_observation {
    long result;
    word cookie;
    u32 events, offset, wakes, reserved;

};
static void record_poll_result(long rc, const struct ep_event *ready, unsigned pos,
                               unsigned wakes) {
    struct poll_observation note={rc,ready->key,ready->events,pos,wakes,0};
    int channel_fd=channel('E');
    if(channel_fd>=0){
        writefd(channel_fd,&note,sizeof note);
        closefd(channel_fd);
    }
}

/* Drive the ring to EAGAIN while the peer is still withholding reads, then
 * complete each short write from the same offset after EPOLLOUT. */
static int upload_with_poll(int fd, byte *buf, unsigned block, unsigned size) {
    int ep = S1(NR_EPOLL_CREATE1,0);
    struct ep_event watch = {4,71};
    if (ep<0 || S4(NR_EPOLL_CTL,ep,1,fd,&watch)!=0) {
        if (ep>=0)closefd(ep);
        return 6;
    }
    unsigned pos=0, wakes=0;
    int result=0;
    while (pos<size) {
        unsigned off=pos%block, n=block-off;
        if (n>size-pos)n=size-pos;
        long filled=S4(NR_SENDTO,fd,buf+off,n,0x4040);
        if (filled==-11) {
            struct ep_event ready={0,0};
            long rc=call(NR_EPOLL_PWAIT,ep,(long)&ready,1,30000,0,0);
            if (rc!=1 || !(ready.events&4) || ready.key!=71) {
                record_poll_result(rc,&ready,pos,wakes);
                result=7;
                break;
            }
            wakes++;
            continue;
        }
        if (filled<=0 || (unsigned long)filled>n) {result=8;break;}
        pos+=(unsigned)filled;
    }
    closefd(ep);
    return !result && wakes==0?9:result;
}

static int upload(int fd,byte tag) {
    const unsigned block=32768;
    unsigned size=tag=='X'?8*1024*1024:(tag=='U'?2*1024*1024:48*1024);
    long map=call(NR_MMAP,0,block,3,0x22,-1,0);
    if(map<0)return 1;
    byte *buf=(byte*)map;
    for(unsigned i=0;i<block;i++)buf[i]=(byte)i;
    byte ready=0;
    int d=S1(NR_DUP,fd), result=0;
    if(d<0 || readfd(fd,&ready,1)!=1 || ready!='s')result=2;
    unsigned pos=0,method=0;
    if(!result && tag=='U'){
        int pid=S2(NR_CLONE,17,0),status=0;
        if(pid==0)exit_child(writefd(d,buf,256)==256?0:1);
        if(pid<0 || wait_status(pid,&status) || status)result=3;
        else pos=256;
    }
    if (!result && tag=='X') {
        result=upload_with_poll(d,buf,block,size);
        if (!result)pos=size;
    }
    while(!result && pos<size) {
        unsigned off=pos%block;
        unsigned n=block-off;
        if(n>size-pos)n=size-pos;
        long copied=send_block(d,buf+off,n,method++&3);
        if(copied<=0 || (unsigned long)copied>n){result=4;break;}
        pos+=(unsigned)copied;
    }
    if(!result && tag!='V' && (readfd(fd,&ready,1)!=1 || ready!='y'))result=5;
    if(d>=0)closefd(d);
    S2(NR_MUNMAP,map,block);
    return result;
}
/* SHUT_WR seals the shared producer but permits a reply after the FIN.
 * SHUT_RD drains the already published prefix and keeps writing possible. */
static int shutdown_case(int fd, byte tag) {
    const int shutdown_nr = 210;
    byte reply[4];
    if (S2(shutdown_nr, fd, 9) != -22) return 1;
    int d = S1(NR_DUP, fd);
    if (d < 0) return 2;
    int code = 0;
    if (tag == 'H') {
        if (writefd(fd, "abc", 3) != 3 || S2(shutdown_nr, d, 1) != 0) code=3;
        else if (S4(NR_SENDTO, fd, "x", 1, 0x4000) != -32) code=4;
        else if (readfd(fd, reply, 1) != 1 || reply[0]!='h' || readfd(fd, reply, 1)!=0) code=5;
    } else if (tag == 'D') {
        if (S4(NR_RECVFROM,fd,reply,1,2)!=1 || S2(shutdown_nr,d,0)!=0) code=6;
        else if (readfd(fd,reply,3)!=3 || reply[0]!='a' || reply[2]!='c') code=7;
        else if (readfd(fd,reply,1)!=0 || writefd(d,"d",1)!=1) code=8;
    } else {
        if (S2(shutdown_nr,d,2)!=0 || readfd(fd,reply,1)!=0) code=9;
        else if (S4(NR_SENDTO,fd,"x",1,0x4000)!=-32) code=10;
    }
    closefd(d);
    return code;
}
void _start(void) {
    int failures=0;
    for(const char *tag="UVHDQX";*tag;tag++) {
        int fd=channel(*tag);
        int result=6;
        if(fd>=0)result=(*tag=='U' || *tag=='V' || *tag=='X') ? upload(fd,*tag) : shutdown_case(fd,*tag);
        if(fd>=0)closefd(fd);
        if(result)failures++;
        record(*tag,result);
    }
    writefd(1,failures?"failed\n":"passed\n",7);
    S1(NR_EXIT_GROUP,failures);
    __builtin_unreachable();
}
