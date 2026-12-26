// 1 文字を Unicode の 1 符号位置として数えます。改行も含みます。
struct Summary {
    unsigned lines, characters, pending, done;
};

extern "C" Summary summarize(const char* text, unsigned size) {
    Summary counts{};
    bool indent = true;
    for (unsigned i = 0; i < size; ++i) {
        const auto c = static_cast<unsigned char>(text[i]);
        if ((c & 0xc0) != 0x80) ++counts.characters;

        if (c == '\n') {
            ++counts.lines;
            indent = true;
            continue;
        }
        if (!indent || c == ' ' || c == '\t') continue;
        indent = false;
        const char* p = text + i;
        if (size - i >= 5 && p[0] == '-' && p[1] == ' ' &&
            p[2] == '[' && p[4] == ']') {
            if (p[3] == ' ') ++counts.pending;
            if (p[3] == 'x' || p[3] == 'X') ++counts.done;
        }
    }
    if (size && text[size - 1] != '\n') ++counts.lines;
    return counts;
}

#if __STDC_HOSTED__
#include <iostream>
#include <iterator>
#include <string>

int main() {
    std::string text(std::istreambuf_iterator<char>(std::cin), {});
    const auto s = summarize(text.data(), text.size());
    std::cout << s.lines << " 行  " << s.characters << " 文字\n"
              << "未完了 " << s.pending << " 件  完了 " << s.done << " 件\n";
}
#endif
