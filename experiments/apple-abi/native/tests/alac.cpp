#include "../loader.h"
#include "../shim/api.h"
#include <fstream>
#include <iostream>
#include <iterator>
#include <stdexcept>
#include <vector>

int main(int argc, char** argv) {
    try {
        if (argc != 3) throw std::runtime_error("expected runtime and synthetic ALAC fixture");
        AndroidRuntime runtime(argv[1], std::filesystem::canonical("/proc/self/exe"));
        runtime.load("libc++_shared.so");
        runtime.publish_android_roots();
        auto* shim = runtime.load_shim();
        const auto probe = reinterpret_cast<decltype(&cestbon_apple_abi_probe_alac)>(
            runtime.symbol(shim, "cestbon_apple_abi_probe_alac"));
        std::ifstream file(argv[2], std::ios::binary);
        const std::vector<uint8_t> data{std::istreambuf_iterator<char>(file), {}};
        const auto u32 = [&](size_t offset) {
            if (offset + 4 > data.size()) throw std::runtime_error("truncated fixture");
            return uint32_t(data[offset]) << 24 | uint32_t(data[offset + 1]) << 16 |
                   uint32_t(data[offset + 2]) << 8 | uint32_t(data[offset + 3]);
        };
        const auto child = [&](size_t begin, size_t end, uint32_t kind) {
            for (size_t offset = begin; offset + 8 <= end;) {
                const auto size = u32(offset);
                if (size < 8 || size > end - offset) break;
                if (u32(offset + 4) == kind) return offset;
                offset += size;
            }
            throw std::runtime_error("missing fixture atom");
        };
        size_t parent = child(0, data.size(), 0x6d6f6f76); // moov/trak/mdia/minf/stbl
        for (const uint32_t kind : {0x7472616bU, 0x6d646961U, 0x6d696e66U, 0x7374626cU})
            parent = child(parent + 8, parent + u32(parent), kind);
        const auto atom = [&](uint32_t kind) { return child(parent + 8, parent + u32(parent), kind); };
        const auto stsd = atom(0x73747364);
        const auto entry = stsd + 16;
        const auto config = child(entry + 36, entry + u32(entry), 0x616c6163);
        if (u32(config) != 36) throw std::runtime_error("unexpected ALAC cookie");
        const auto* cookie = data.data() + config + 12;
        const auto rate = u32(config + 32);
        const auto frames = u32(config + 12);
        const auto bits = cookie[5], channels = cookie[9];
        const AppleMediaFormat format{rate, channels, 0x616c6163, bits, frames, cookie, 24};
        const auto stsz = atom(0x7374737a), stco = atom(0x7374636f);
        if (u32(stsz + 12) || u32(stco + 12) != 1) throw std::runtime_error("expected variable packets in one fixture chunk");
        const auto count = u32(stsz + 16);
        std::vector<AppleMediaSample> packets;
        size_t offset = u32(stco + 16);
        for (uint32_t i = 0; i < count; ++i) {
            const auto size = u32(stsz + 20 + i * 4);
            if (offset + size > data.size()) throw std::runtime_error("truncated packet");
            packets.push_back({data.data() + offset, size, uint64_t(i) * frames * 1000000 / rate,
                               uint64_t(frames) * 1000000 / rate, 0});
            offset += size;
        }
        AppleAacReport report{};
        const int status = probe(&format, packets.data(), packets.size(), &report);
        std::cout << "alac_status=" << status << " frames=" << report.frames
                  << " bits=" << unsigned(bits) << " rate=" << report.sample_rate << " channels=" << report.channels << '\n';
        return status ? 1 : 0;
    } catch (const std::exception& error) {
        std::cerr << error.what() << '\n';
        return 1;
    }
}
