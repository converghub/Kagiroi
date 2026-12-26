// Native Memory City 2.3.1. No saved data or screen capture enters the mesh.
// All coordinates, the seven network layers and the 512 lanes are authored by
// the C++ world. The two reference cameras come from its own flight direction.
#include "Journey.hpp"
#include "Architecture.hpp"
#include <bit>
#include <fstream>
#include <iostream>
#include <source_location>

namespace {
using namespace sora;
static_assert(std::endian::native == std::endian::little);
void check(bool ok) {
    if (!ok) throw std::runtime_error("unexpected native topology or range");
}

template<class T> T quantize(float f, std::source_location from = std::source_location::current()) {
    const auto v = std::lround(f);
    if (!std::isfinite(f) || v < std::numeric_limits<T>::min() || v > std::numeric_limits<T>::max())
        throw std::runtime_error("native coordinate outside range at " + std::to_string(from.line()) + ": " + std::to_string(f));
    return T(v);
}
uint8_t channel(float x) { return quantize<uint8_t>(255 * clamp(x)); }

struct Point {
    int16_t x,y,z;
    Point(F4 p) : x(quantize<int16_t>(p.x*128)), y(quantize<int16_t>(p.y*128)),
        z(quantize<int16_t>(p.z*128)) {}
};
struct Color {
    uint8_t r,g,b,kind;
    Color(F4 c, float k) : r(channel(sqrtf(clamp(c.x/4)))), g(channel(sqrtf(clamp(c.y/4)))),
        b(channel(sqrtf(clamp(c.z/4)))), kind(quantize<uint8_t>(k)) {}
};
struct Surface {
    Point p;
    uint8_t u,v;
    Color color;
    int8_t nx,ny,nz;
    uint8_t opacity;
    Surface(const Vertex& a) : p(a.p), u(channel(a.tex.x)), v(channel(a.tex.y)), color(a.colour,a.p.w),
        nx(quantize<int8_t>(clamp(a.n.x,-1,1)*127)),ny(quantize<int8_t>(clamp(a.n.y,-1,1)*127)),
        nz(quantize<int8_t>(clamp(a.n.z,-1,1)*127)),opacity(channel(a.colour.w)) {}
};
struct Brick {
    Point p;
    uint16_t dx,dy,dz;
    Color color;
    int16_t q[4];
    Brick(const Box& a) : p(a.p),dx(quantize<uint16_t>(512*a.extent.x)),
        dy(quantize<uint16_t>(512*a.extent.y)),dz(quantize<uint16_t>(512*a.extent.z)),color(a.colour,a.p.w) {
        F4 rotation=a.extent.w<-.5f?a.rotation:quat(a.rotation.y,a.rotation.x,-a.rotation.z).vector;
        for (int i=0;i<4;i++)q[i]=quantize<int16_t>(32767*clamp(rotation[i],-1,1));
    }
};
struct Ray {
    Point start,finish;
    Color color;
    uint16_t width,id;
};
struct Light {
    Point p;
    uint16_t size;
    Color color;
};
static_assert(sizeof(Surface)==16 && sizeof(Brick)==24 && sizeof(Ray)==20 && sizeof(Light)==12);
struct Writer {
    std::ofstream file;
    size_t restored=0;
    explicit Writer(const char* path) : file(path,std::ios::binary) {
        file.exceptions(std::ios::badbit|std::ios::failbit);
    }
    template<class T> void scalar(T v) {file.write(reinterpret_cast<const char*>(&v),sizeof(T));}
    void position(V p) {scalar(p.x);scalar(p.y);scalar(p.z);}
    template<class T> void section(const std::vector<T>& values) {
        check(values.size()<4'000'000);
        scalar(uint32_t(values.size()));
        file.write(reinterpret_cast<const char*>(values.data()),sizeof(T)*values.size());
        if((values.size()*sizeof(T))%4)scalar(uint16_t(0));
    }
    void triangles(const SurfaceBatch& batch) {
        std::vector<Surface> surfaces;
        surfaces.reserve(batch.verts.size());
        for (size_t i=0;i<batch.verts.size();i++) {
            Vertex v=batch.verts[i];
            if (!std::isfinite(v.p.x) || !std::isfinite(v.p.y) || !std::isfinite(v.p.z)) {
                // Architecture.cpp::lantern uses powf(sinf(pi), .573f).
                // In binary32 sin(pi) can be just below zero. Recover the
                // exact t=1 rim from the equal radii at 0/1 and 1/4,3/4.
                // This also works for tilted and scaled lanterns.
                check(i>=16 && v.p.w==float(Lamp) && v.tex.y==1);
                for (int j:{16,12,4}) {
                    auto& a=batch.verts[i-j];
                    check(a.p.w==float(Lamp) && a.tex.x==v.tex.x && a.tex.y==1.f-j/16.f);
                }
                v.p=batch.verts[i-16].p+2*(batch.verts[i-4].p-batch.verts[i-12].p);
                restored++;
            }
            surfaces.emplace_back(v);
        }
        std::vector<int16_t> indices;
        int prior=0;
        for(uint32_t n:batch.indices) {
            check(n<surfaces.size());
            indices.push_back(quantize<int16_t>(int(n)-prior));
            prior=int(n);
        }
        section(surfaces);
        section(indices);
    }
    void scene(const Geometry& g) {
        triangles(g.opaque);
        triangles(g.glass);
        std::vector<Brick> boxes(g.boxes.begin(),g.boxes.end());
        section(boxes);
        std::vector<Ray> rays;
        for(const auto* list:{&g.lines,&g.filaments}) {
            for(size_t i=0;i<list->size();) {
                // Coalesce consecutive samples only on the same strand,
                // preserving its endpoints, colour and owner.
                const auto& a=(*list)[i];
                size_t end=i+1;
                for(;end<list->size() && end-i<6;end++) {
                    const auto& b=(*list)[end];
                    if (!simd_all(b.start==(*list)[end-1].finish) ||
                        !simd_all(a.colour==b.colour) || !simd_all(a.meta==b.meta))break;
                    auto from=xyz(a.start), chord=xyz(b.finish)-from;
                    auto axis=unit(chord);
                    float tolerance=a.meta.y>0?.015f:.042f;
                    bool fits=true;
                    for(size_t j=i;j<end;j++) {
                        auto delta=xyz((*list)[j].finish)-from;
                        if(len(delta-axis*clamp(dot(axis,delta),0,len(chord)))>tolerance){fits=false;break;}
                    }
                    if(!fits)break;
                }
                rays.push_back({a.start,(*list)[end-1].finish,Color(a.colour,a.colour.w),
                    quantize<uint16_t>(a.meta.y*2048),quantize<uint16_t>(clamp(a.meta.x,0,65535))});
                i=end;
            }
        }
        section(rays);
        std::vector<Light> lights;
        for(auto& p:g.points)lights.push_back({p.p,quantize<uint16_t>(p.p.w*1024),Color(p.colour,p.colour.w)});
        section(lights);
        std::cout<<"triangles="<<(g.opaque.indices.size()+g.glass.indices.size())/3<<" boxes="<<boxes.size()
                 <<" strands="<<rays.size()<<" lights="<<lights.size()<<" lamp_rims="<<restored<<" bytes="<<file.tellp()<<'\n';
    }
    void lenses(float t) {
        for(float aspect:{1.6f, .53333f}) {
            auto f=journey::voyage(t,aspect);
            V dir=unit(f.target-f.eye);
            position(f.eye); scalar(-heading(dir));scalar(-elevation(dir));scalar(f.roll);
            scalar(tanf(f.fov*sora::pi/360));position(f.position);
            scalar(f.angle);scalar(f.nose);scalar(f.bank);scalar(f.scale);
        }
    }
    void navigation() {
        position(nucleus); scalar(shell);
        for(auto point:terminals)position(point);
        for(int i=0;i<districts;i++)for(int j=0;j<lanes;j++) {
            Transfer link(i,j);
            V a=link.outside(0),b=link.outside(1);
            position(a); position(b); position(link.outside(.5f)-(a+b)*.5f);
            scalar(link.offset);scalar(link.period);scalar(link.span);
        }
        lenses(23.47f);
        lenses(21.23f);
    }
};
}

int main(int argc,char** argv) try {
    check(argc==3);
    Geometry g;
    hub(g);exterior(g);
    Writer nexus(argv[1]);
    nexus.scalar(uint32_t(0x314e474b)); // KGN1
    nexus.navigation();
    nexus.scene(g);
    Writer corridor(argv[2]);
    corridor.scalar(uint32_t(0x3143474b)); // KGC1
    corridor.scene(town(false));
} catch(const std::exception& e) {
    std::cerr<<e.what()<<'\n';
    return 1;
}
