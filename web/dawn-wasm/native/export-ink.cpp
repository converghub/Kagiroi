// Offline adapter for Soranowa 記憶を編む街 Metal 2.3.1, build 16.
// Explicitly link only the native geometry and flight code. No records, saved
// sessions, resident names or screenshots are needed or read by this tool.
#include "Flight.hpp"
#include <bit>
#include <fstream>
#include <iostream>
#include <limits>

namespace {
using namespace sora;
using std::size_t;
static_assert(std::endian::native == std::endian::little);

void require(bool ok, const char* why) {
    if (!ok) throw std::runtime_error(why);
}

struct Output {
    std::ofstream file;
    explicit Output(const char* name) : file(name, std::ios::binary) {
        file.exceptions(std::ios::badbit | std::ios::failbit);
    }
    template<class T> void write(const T& value) {
        file.write(reinterpret_cast<const char*>(&value), sizeof(T));
    }
    template<class T> void section(const std::vector<T>& records) {
        require(records.size() <= UINT32_MAX, "section overflow");
        write(uint32_t(records.size()));
        file.write(reinterpret_cast<const char*>(records.data()), records.size() * sizeof(T));
    }
};

int16_t fixed(float value, int scale) {
    long n = std::lround(value * scale);
    if (!std::isfinite(value) || n < INT16_MIN || n > INT16_MAX)
        throw std::runtime_error("coordinate overflow: " + std::to_string(value) + " * " + std::to_string(scale));
    return int16_t(n);
}
struct Position {
    int16_t x, y, z;
    explicit Position(F4 p) : x(fixed(p.x,128)), y(fixed(p.y,128)), z(fixed(p.z+88.f,128)) {}
};
struct Paint {
    uint8_t r, g, b, kind;
    static uint8_t encode(float value) {
        return uint8_t(std::lround(127.5f * std::sqrt(clamp(value,0,4))));
    }
    Paint(F4 c, int type) : r(encode(c.x)), g(encode(c.y)), b(encode(c.z)), kind(type) {}
};
struct Surface {
    Position p;
    int16_t kind, u, v, bendX, bendZ, seed, flags;
    explicit Surface(const Vertex& a)
        : p(a.p), kind(a.p.w), u(fixed(a.tex.x,kind==23 || kind==27 ? 16:16384)),
          v(fixed(a.tex.y,16384)), bendX(fixed(a.colour.x,256)), bendZ(fixed(a.colour.z,256)),
          seed(fixed(a.tex.z,64)), flags(kind==27 ? (int(a.n.w) + 4 * (a.tex.w>0) +
                8 * int(std::lround(255.f*a.colour.w))) : 0) {}
};
struct Grid { uint32_t rows, columns; };
struct Mark { Position p; int16_t size; Paint color; };
struct Cube { Position p; int16_t yaw, width, height, depth, pitch; Paint color; };
struct Fold { float x, y, z, weight, hinge; };
static_assert(sizeof(Surface)==20 && sizeof(Grid)==8 && sizeof(Mark)==12 &&
              sizeof(Cube)==20 && sizeof(Fold)==20);

// A web grid samples actual vertices of one original SurfaceBatch::grid.
// Verify *all* source indices, including the strips we drop. A new topology
// must never be silently interpreted using the preceding version's layout.
void exportGrids(Output& out, const SurfaceBatch& batch) {
    std::vector<Grid> grids;
    std::vector<Surface> surfaces;
    const auto& indices=batch.indices;
    uint32_t base=0;
    size_t k=0;
    auto check=[&](uint32_t want) {
        require(k < indices.size() && indices[k++]==want, "unexpected SurfaceBatch topology");
    };
    while (k<indices.size()) {
        uint32_t width=indices.at(k+1)-base;
        require(width>=2 && width<=127, "unexpected grid width");
        uint32_t height=0;
        while(k<indices.size() && indices[k]==base+height*width) {
            for(uint32_t x=0; x+1<width; ++x) {
                const uint32_t i=base+height*width+x, j=i+width;
                check(i); check(j); check(j+1); check(i); check(j+1); check(i+1);
            }
            ++height;
        }
        require(height>0, "empty grid");
        const int kind=int(batch.verts.at(base).p.w);
        const int sy=kind==27 ? 5 : kind==25 || kind==26 ? 2 : kind==23 && width<20 ? 2 : 3;
        const int sx=kind==25 || kind==27 || (kind==23 && width>20) ? 2 : 1;
        Grid grid{(height+sy-1)/sy, (width+sx-2)/sx};
        grids.push_back(grid);
        for(uint32_t y=0; y<=grid.rows; ++y) for(uint32_t x=0; x<=grid.columns; ++x) {
            const auto& v=batch.verts.at(base+std::min(y*sy,height)*width+std::min(x*sx,width-1));
            require(int(v.p.w)==kind, "mixed grid");
            surfaces.emplace_back(v);
        }
        base+=(height+1)*width;
    }
    require(base==batch.verts.size(), "unreferenced native vertices");
    out.section(grids);
    out.section(surfaces);
    std::cout << "grids " << grids.size() << ", surface vertices " << batch.verts.size()
              << " -> " << surfaces.size() << '\n';
}

// Preserve strand boundaries and both endpoints. Straight pieces may share
// a chord, but never join across an ID, pigment, width or direction break.
void exportThreads(std::vector<Mark>& lines, const std::vector<Strand>& strands) {
    for(size_t i=0; i<strands.size();) {
        const auto& s=strands[i];
        size_t end=i+1;
        for(; end<strands.size() && end-i<10; ++end) {
            const auto& next=strands[end];
            if (!simd_all(next.start==strands[end-1].finish) || !simd_all(next.colour==s.colour) ||
                next.meta.x!=s.meta.x || next.meta.y!=s.meta.y) break;
            const auto a=xyz(s.start), chord=xyz(next.finish)-a;
            const float length=dot(chord,chord);
            bool fits=length>1e-9f;
            const float tolerance = s.colour.w==17 ? .016f : .041f;
            for(size_t j=i; fits && j<end; ++j) {
                const auto q=xyz(strands[j].finish)-a;
                fits=len(q-chord*clamp(dot(q,chord)/length))<=tolerance;
            }
            if (!fits) break;
        }
        const Paint paint(s.colour,int(s.colour.w));
        const auto width=fixed(s.meta.y,4096);
        lines.push_back({Position(s.start),width,paint});
        lines.push_back({Position(strands[end-1].finish),width,paint});
        i=end;
    }
}

using Pose=std::array<float,23>;
Pose cameraPose(const Flight& flight) {
    require(flight.world==7, "unexpected portal in Ink flight");
    const auto lens=flight.lens();
    const auto eye=lens.c.pos;
    const auto crane=simd_mul(lens.c.view(),lens.crane());
    Pose row{eye.x,eye.y,eye.z,flight.yaw,flight.pitch,lens.c.half,flight.flutter()};
    for(int i=0; i<16; ++i) row[7+i]=crane.columns[i/4][i%4];
    return row;
}
void exportFlights(Output& out) {
    std::vector<Pose> stops,tour;
    for(int id=-1; id<Modules; ++id) {
        Flight flight;
        flight.jump(Kagiroi);
        if(id>=0) flight.visitModule(id);
        for(int i=0; i<256 && flight.pilot.active(); ++i) flight.step(.05f);
        require(!flight.pilot.active(),"unreachable observation point");
        for(int i=0;i<14;++i) flight.step(.05f);
        stops.push_back(cameraPose(flight));
    }
    Flight flight;
    flight.inkFlight();
    do {
        tour.push_back(cameraPose(flight));
        require(tour.size()<2400, "unbounded camera flight");
        flight.step(.05f); // Flight::step internally integrates at 120 Hz.
    } while(flight.pilot.active());
    tour.push_back(cameraPose(flight));
    out.section(stops);
    out.section(tour);
    std::cout << "camera poses " << stops.size() << " + " << tour.size() << '\n';
}

void exportScene(Output& out) {
    const auto world=pathsOfInk(), bird=crane();
    out.write(uint32_t(0x3149474b)); // KGI1
    for(int i=0; i<Modules; ++i) out.write(f4(islandCentre(i),islandRadius(i)));
    exportFlights(out);
    std::vector<Fold> folds;
    for(uint32_t index:bird.opaque.indices) {
        const auto& v=bird.opaque.verts.at(index);
        require(v.p.w==float(Paper),"unexpected crane surface");
        folds.push_back({v.p.x,v.p.y,v.p.z,v.colour.x,v.n.w});
    }
    out.section(folds);
    exportGrids(out,world.opaque);
    std::vector<Mark> lines,points;
    std::vector<Cube> cubes;
    exportThreads(lines,world.lines);
    exportThreads(lines,world.filaments);
    for(const auto& p:world.points) points.push_back({Position(p.p),fixed(p.p.w,4096),Paint(p.colour,int(p.colour.w))});
    for(const auto& b:world.boxes) {
        const Paint paint(b.colour,int(b.p.w));
        if(b.p.w==14 || b.p.w==float(InkDust)) {
            points.push_back({Position(b.p),fixed(b.extent.x,4096),paint});
        } else {
            require(b.extent.w>=0 && b.rotation.z==0, "unsupported box transform");
            cubes.push_back({Position(b.p),fixed(b.rotation.y,2048),fixed(b.extent.x,4096),
                fixed(b.extent.y,4096),fixed(b.extent.z,4096),fixed(b.rotation.x,2048),paint});
        }
    }
    out.section(lines);
    out.section(points);
    out.section(cubes);
    out.file.close();
    std::cout << "crane vertices " << folds.size() << ", strands " << world.lines.size()+world.filaments.size()
              << " -> " << lines.size()/2 << ", points " << points.size() << ", cubes " << cubes.size() << '\n';
}
} // namespace

int main(int argc,char** argv) {
    if(argc!=2) return 2;
    try { Output out(argv[1]); exportScene(out); }
    catch(const std::exception& e) { std::cerr << e.what() << '\n'; return 1; }
}
