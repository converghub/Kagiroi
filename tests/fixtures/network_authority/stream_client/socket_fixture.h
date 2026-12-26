/* Shared freestanding Linux/AArch64 calls and loopback control for both fixed fixtures. */
typedef unsigned char byte;
typedef unsigned int u32;
typedef unsigned long word;
struct timespec64 { long seconds, nanoseconds; };
struct pollfd { int fd; short events, returned; };
struct ep_event { u32 events; word key; };
struct iovec { void *base; word len; };
struct msghdr {
    void *name; u32 namelen, pad;
    struct iovec *iov; word iovlen;
    void *control; word controllen; int flags, pad2;
};

enum {
    NR_DUP=23, NR_EPOLL_CREATE1=20, NR_EPOLL_CTL=21, NR_EPOLL_PWAIT=22,
    NR_IOCTL=29, NR_CLOSE=57, NR_PIPE2=59, NR_READ=63, NR_WRITE=64, NR_WRITEV=66, NR_SENDMSG=211, NR_SENDTO=206,
    NR_PSELECT6=72, NR_PPOLL=73, NR_EXIT=93, NR_NANOSLEEP=101, NR_KILL=129,
    NR_SOCKET=198, NR_CONNECT=203, NR_RECVFROM=207, NR_RECVMSG=212,
    NR_BIND=200, NR_LISTEN=201, NR_SHUTDOWN=210, NR_ACCEPT4=242,
    NR_CLONE=220, NR_EXIT_GROUP=94, NR_MMAP=222, NR_MUNMAP=215, NR_WAIT4=260
};
static long call(long nr, long a, long b, long c, long d, long e, long f) {
    register long n __asm__("x8")=nr;
    register long x0 __asm__("x0")=a, x1 __asm__("x1")=b, x2 __asm__("x2")=c;
    register long x3 __asm__("x3")=d, x4 __asm__("x4")=e, x5 __asm__("x5")=f;
    __asm__ volatile("svc 0" : "+r"(x0) : "r"(n),"r"(x1),"r"(x2),"r"(x3),"r"(x4),"r"(x5) : "memory","cc");
    return x0;
}
#define S0(n) call((n),0,0,0,0,0,0)
#define S1(n,a) call((n),(long)(a),0,0,0,0,0)
#define S2(n,a,b) call((n),(long)(a),(long)(b),0,0,0,0)
#define S3(n,a,b,c) call((n),(long)(a),(long)(b),(long)(c),0,0,0)
#define S4(n,a,b,c,d) call((n),(long)(a),(long)(b),(long)(c),(long)(d),0,0)
static long readfd(int fd, void *buf, int n) { return S3(NR_READ,fd,buf,n); }
static long writefd(int fd, const void *buf, int n) { return S3(NR_WRITE,fd,buf,n); }
static void closefd(int fd) { S1(NR_CLOSE,fd); }
static __attribute__((noreturn)) void exit_child(long status) { S1(NR_EXIT,status); __builtin_unreachable(); }
static void sleep_ms(long ms) {
    struct timespec64 t={ms/1000,(ms%1000)*1000000};
    S2(NR_NANOSLEEP,&t,0);
}
static int channel(byte command) {
    /* sockaddr_in for 10.0.2.2 port 38174, network order. */
    static const byte address[16]={2,0,0x95,0x1e,10,0,2,2};
    int fd=S3(NR_SOCKET,2,1,6);
    if(fd<0) return fd;
    long r=S3(NR_CONNECT,fd,address,sizeof address);
    if(r==0 && writefd(fd,&command,1)==1) return fd;
    closefd(fd);
    return r<0?(int)r:-5;
}
static int wait_status(int pid,int *status) {
    for(int i=0;i<80;i++) {
        long r=S4(NR_WAIT4,pid,status,1,0);
        if(r==pid)return 0;
        if(r<0)return 1;
        sleep_ms(40);
    }
    S2(NR_KILL,pid,9);S4(NR_WAIT4,pid,status,0,0);
    return 2;
}

static void record(byte op,int value) {
    /* The observer records a result only when the guest posts this exact row. */
    byte row[3]={1,op,(byte)value};
    int fd=channel('T');
    if(fd>=0){writefd(fd,row,sizeof row);closefd(fd);}

}
