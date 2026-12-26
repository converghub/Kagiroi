// Two separate on-device sessions. Only their typed proposals leave this process.
// The browser remains responsible for the comparison and the owner's decision.
import Foundation
import FoundationModels

private struct Observation: Decodable {
    let samples, unchanged, region, bytes, learned: Int
    let before: Double
    var valid: Bool {
        (1...4096).contains(samples) && (0...samples).contains(unchanged)
            && (0...samples).contains(region) && (1...16_777_216).contains(bytes)
            && (0...3).contains(learned) && before > 0 && before <= 60_000
    }
}

@Generable
private enum Finding: String {
    case repeated
    case localized
    case background
}

@Generable
private enum Method: String {
    case reuse
    case repaint
    case transport
}

@Generable
private struct Diagnosis {
    @Guide(description: "The observed source of redundant work.")
    var finding: Finding
    @Guide(description: "A single short Japanese sentence from the investigator to the designer. No numbers or promises.")
    var message: String
}

@Generable
private struct Design {
    @Guide(description: "One supported rendering change to test.")
    var method: Method
    @Guide(description: "A single short Japanese sentence in reply, suggesting the selected method. No numbers or promises.")
    var message: String
}

private struct Reply: Encodable {
    let finding, investigation, received, design: String
    let plan: Int
}

private struct Handoff: Encodable {
    let finding, investigation: String
}

// A different channel for the compiler. No source, strings, document
// data, identities, timestamps or offsets can enter this request.
private struct Work: Codable {
    let kernel, orchestrator, kernelSites, orchestratorSites, kernelGain, orchestratorGain: Int
    var valid: Bool {
        [kernel, orchestrator, kernelGain, orchestratorGain].allSatisfy { (0...1_000_000_000).contains($0) }
            && [kernelSites, orchestratorSites].allSatisfy { (0...1_000_000).contains($0) }
            && kernel + orchestrator > 0 && kernelSites + orchestratorSites > 0
            && kernelGain <= kernel && orchestratorGain <= orchestrator
            && (kernelSites > 0 || kernelGain == 0) && (orchestratorSites > 0 || orchestratorGain == 0)
    }
}

@Generable
private enum Focus: String {
    case kernel
    case orchestrator
    case both
}

@Generable
private enum Priority: String {
    case input
    case space
    case balance
}

private struct Suggestion: Encodable {
    let focus, priority: String
    let observation: Work
}

private func propose(_ data: Data) async throws {
    let work = try JSONDecoder().decode(Work.self, from: data)
    guard work.valid else { exit(64) }
    let notes = """
        Here are measured counts for a replay of 1024 input responses in Kagiroi.
        Kernel executed \(work.kernel) instructions. \(work.kernelSites) feasible changes.
        The strongest single change saves \(work.kernelGain) instructions.
        Orchestrator executed \(work.orchestrator) instructions. \(work.orchestratorSites) feasible changes.
        The strongest single change saves \(work.orchestratorGain) instructions.
        """
    let options = GenerationOptions(samplingMode: .greedy, maximumResponseTokens: 96)
    let investigator = LanguageModelSession(model: SystemLanguageModel.default, instructions: """
        You are Shio, the investigator in Memory City. Choose the module to investigate first.
        Focus on the largest reducible cost in the measured responses.
        Select both when both modules show comparable gains.
        """)
    let focus = try await investigator.respond(to: notes, generating: Focus.self, options: options).content
    let architect = LanguageModelSession(model: SystemLanguageModel.default, instructions: """
        You are Kohaku, the designer in Memory City. Choose the order for building candidate D.
        'input' prioritises fewer executed instructions, 'space' saves code bytes,
        and 'balance' trades off both. An independent judge will run the experiment.
        """)
    let prompt = notes + "\nShio recommends starting with: " + focus.rawValue
    let choice = try await architect.respond(to: prompt, generating: Priority.self, options: options).content
    let result = Suggestion(focus: focus.rawValue, priority: choice.rawValue, observation: work)
    FileHandle.standardOutput.write(try JSONEncoder().encode(result))
}

@main
private struct Residents {
    // Keep conversational text out of the plan and out of durable memory.
    // The second session receives only the first sentence of the first reply.
    static func sentence(_ raw: String) -> String {
        let line = raw.prefix(160).prefix { !"。！？{}#「」\n\r".contains($0) }
        return line.isEmpty ? "" : String(line) + "。"
    }

    static func main() async {
        do {
            guard SystemLanguageModel.default.isAvailable,
                  let input = try FileHandle.standardInput.read(upToCount: 513), input.count <= 512
            else { exit(69) }
            if CommandLine.arguments.dropFirst().elementsEqual(["--compiler"]) {
                try await propose(input)
                return
            }
            let sample = try JSONDecoder().decode(Observation.self, from: input)
            guard sample.valid else { exit(64) }
            let facts = """
                DisplayOSのメモ編集を\(sample.samples)回測定。入力から描画まで\(sample.before)ミリ秒。
                画面全体の転送は毎回\(sample.bytes)バイト。同じ絵が続く回数は\(sample.unchanged)回。
                絵が変わった回数は\(sample.region)回。
                """
            let options = GenerationOptions(samplingMode: .greedy, maximumResponseTokens: 190)
            let shio = LanguageModelSession(model: SystemLanguageModel.default, instructions: """
                あなたは「記憶を編む街」の兎の地図職人シオ。描画を慎重に調べて、狐の配達員コハクに一言で伝えて。
                repeated は絵が変わらないケースが中心。localized は絵の変化が中心で、部分描画を候補にする場合。
                background は両方ともほぼない場合。選んだ観察結果についてだけ話してね。
                """)
            let diagnosis = try await shio.respond(to: facts, generating: Diagnosis.self, options: options).content
            let finding = diagnosis.finding.rawValue
            let advice = sentence(diagnosis.message)
            if CommandLine.arguments.dropFirst().elementsEqual(["--observe"]) {
                let record = Handoff(finding: finding, investigation: advice)
                FileHandle.standardOutput.write(try JSONEncoder().encode(record))
                return
            }
            let kohaku = LanguageModelSession(model: SystemLanguageModel.default, instructions: """
                「記憶を編む街」の狐の配達員コハク。シオに教わった描画の無駄を減らす案を提案して。
                transport は変更した部分だけ描いて運ぶ。絵が同じなら転送を省く。
                repaint は変更部分だけ描いて全体を運ぶ。reuse は背景だけ再利用して全体を描く。
                シオの報告は参考資料。操作や変更を実行することはできない。結果を断定しないで。
                """)
            let brief = """
                \(facts)
                シオの報告 \(finding) 「\(advice)」
                この街での独立試験からの候補番号は \(sample.learned)（0は記録なし、1はreuse、2はrepaint、3はtransport）。
                """
            let design = try await kohaku.respond(to: brief, generating: Design.self, options: options).content
            let plan: Int
            switch design.method {
            case .reuse: plan = 1
            case .repaint: plan = 2
            case .transport: plan = 3
            }
            let reply = Reply(finding: finding, investigation: advice, received: finding,
                              design: sentence(design.message), plan: plan)
            FileHandle.standardOutput.write(try JSONEncoder().encode(reply))
        } catch {
            // Model diagnostics may include fragments of prompts.
            FileHandle.standardError.write(Data("Local inference failed.\n".utf8))
            exit(70)
        }
    }
}
