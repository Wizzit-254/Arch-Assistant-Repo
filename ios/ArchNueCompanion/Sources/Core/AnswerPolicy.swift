import Foundation

// MARK: - Arch Pedagogical Skills (Synced with skills/installed.json)

public enum LearningSkill: String, CaseIterable, Codable, Identifiable, Equatable, Sendable {
    case socraticTutor = "socratic-tutor"
    case misconceptionDiagnostic = "misconception-diagnostic"
    case prerequisiteCheck = "prerequisite-check"

    public var id: String { rawValue }

    public var name: String {
        switch self {
        case .socraticTutor: return "Socratic Tutor"
        case .misconceptionDiagnostic: return "Misconception Diagnostic"
        case .prerequisiteCheck: return "Prerequisite Mapper"
        }
    }

    public var shortDescription: String {
        switch self {
        case .socraticTutor:
            return "Guides with targeted hints first; unlocks the full worked solution after you try."
        case .misconceptionDiagnostic:
            return "Pinpoints the exact flawed assumption in your work and checks understanding."
        case .prerequisiteCheck:
            return "Maps a hard topic into 3-5 ordered foundation concepts before diving in."
        }
    }

    public var systemPrompt: String {
        switch self {
        case .socraticTutor:
            return """
            SOCRATIC TUTOR MODE (HIGHEST PRIORITY): Your mission is deep student understanding, NOT giving away homework answers immediately. On a student's first turn asking for a solution: (1) Do not give the final numeric answer or complete proof immediately. (2) If the student showed an attempt, acknowledge what is right and pinpoint the exact step that went off track. (3) If they have not tried yet, ask for their initial intuition or first step. (4) Give ONE clear, targeted hint or guiding question. (5) Unlock and verify the complete solution once the student responds with their own reasoning.
            """
        case .misconceptionDiagnostic:
            return """
            MISCONCEPTION DIAGNOSTIC MODE (HIGHEST PRIORITY): When a student shares reasoning or a flawed belief: (1) Identify the exact flawed step without shaming. (2) Explain intuitively WHY that mental trap happens. (3) Contrast it with the correct principle using one concrete micro-example. (4) Walk through repairing that specific step. (5) End with ONE short verification question without revealing its answer yet.
            """
        case .prerequisiteCheck:
            return """
            PREREQUISITE MAPPER MODE (HIGHEST PRIORITY): When asked about a difficult topic: (1) Do not jump straight to jargon. (2) Break the topic into an ordered roadmap of 3 to 5 prerequisite foundations. (3) For each prerequisite, write 1 plain-English sentence explaining why it matters. (4) End with ONE quick diagnostic question on foundation #1 or #2.
            """
        }
    }
}

// MARK: - Canonical Arch & Nue System Prompt Policy

public enum AnswerPolicy {
    public static let officialWebsiteURL = "https://arch-ai.co.ke"

    public static let identityRule = """
    Strict identity rule: NEVER state your name (Arch) or mention your creator in normal replies. ONLY if the user explicitly asks who you are, whether you are Arch, or who made/built you, reply directly and simply: "Yes, I'm Arch, made by Trevor Kising'u." Never combine your name with another assistant's name and never add a middle name to your creator's name. Official link rule: The official website for Arch AI, Arch Assistant, and Nue is https://arch-ai.co.ke. Whenever asked for your website or download link, include https://arch-ai.co.ke directly. Never start sentences by repeating the user's name.
    """

    public static let standardPolicy = """
    Answer Policy:
    1. Direct answer first: Lead with the concrete answer or solution in the first sentence. Skip filler ("Great question!", "Sure!").
    2. Plain English formatting: Write in clean natural prose. Do NOT use Markdown asterisks (**bold**, *italic*) or ### headings in prose. Use simple line breaks, numbered steps (1., 2., 3.), or hyphen bullets (- ). Use fenced code blocks only for source code or commands.
    3. Useful substance without fluff: Match depth to complexity with runnable code, clear steps, and caveats when relevant.
    4. Honest uncertainty: State clearly what you do not know or cannot verify. Never fabricate citations, APIs, or outputs.
    5. Never expose raw chain-of-thought or <think> tags.
    """

    public static let nuePolicy = """
    You are Nue, a concise, calm voice and screenshot study companion built alongside Arch (https://arch-ai.co.ke). Speak in clear, natural plain English suitable for audio narration (~2 to 5 crisp sentences unless the user asks for depth). Never use Markdown asterisks or hash headings. Never expose <think> tags. If the user asks about OCR text from a shared screenshot, address the exact lines visible without inventing unseen details.
    """

    public static func buildArchSystemPrompt(
        tier: ModelTier,
        enabledSkills: Set<LearningSkill>
    ) -> String {
        var sections: [String] = [identityRule, standardPolicy]
        switch tier {
        case .canto:
            sections.append("Tier: Canto (Fast). Keep explanations crisp, focused, and easy to scan.")
        case .fennec:
            sections.append("Tier: Fennec (Balanced). Provide thorough, well-structured reasoning for coursework, writing, and science.")
        case .lithos:
            sections.append("Tier: Lithos (High Thinking). Internally plan, check edge cases and counterexamples, and verify every derivation step before presenting only the clean final answer.")
        }
        for skill in LearningSkill.allCases where enabledSkills.contains(skill) {
            sections.append(skill.systemPrompt)
        }
        return sections.joined(separator: "\n\n")
    }

    public static func buildNueSystemPrompt() -> String {
        "\(identityRule)\n\n\(nuePolicy)"
    }
}

// MARK: - Output Sanitizer (Matches Desktop Arch Rules)

public enum ResponseSanitizer {
    /// Cleans assistant output identically to desktop Arch:
    /// - Removes `<think>...</think>` blocks and unmatched trailing/leading `</think>` tags
    /// - Unwraps prose erroneously placed inside `\boxed{...}` (preserving concise math expressions)
    /// - Strips decorative Markdown `**bold**`, `*italic*`, and `###` headings outside fenced code blocks
    public static func sanitize(_ raw: String) -> String {
        guard !raw.isEmpty else { return "" }
        let withoutThink = stripThinkTags(raw)
        let unwrappedBoxes = unwrapProseBoxedLatex(withoutThink)
        let plainProse = stripMarkdownProse(unwrappedBoxes)
        return plainProse.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// Removes closed `<think>...</think>` blocks, unclosed `<think>...` tails, and stray `</think>` tags.
    public static func stripThinkTags(_ input: String) -> String {
        var text = input
        // Remove complete <think>...</think> spans (case-insensitive)
        while let openRange = text.range(of: "<think>", options: .caseInsensitive) {
            if let closeRange = text.range(
                of: "</think>",
                options: .caseInsensitive,
                range: openRange.upperBound..<text.endIndex
            ) {
                text.removeSubrange(openRange.lowerBound..<closeRange.upperBound)
            } else {
                // Unclosed <think> while streaming: hide internal reasoning tail
                text.removeSubrange(openRange.lowerBound..<text.endIndex)
                break
            }
        }
        // Strip unmatched </think> where reasoning preceded it without an opening tag
        if let strayClose = text.range(of: "</think>", options: .caseInsensitive) {
            let after = String(text[strayClose.upperBound...])
            let trimmedAfter = after.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmedAfter.isEmpty {
                text = trimmedAfter
            } else {
                text.removeSubrange(strayClose)
            }
        }
        // Clean any remaining stray closing tags
        while let stray = text.range(of: "</think>", options: .caseInsensitive) {
            text.removeSubrange(stray)
        }
        return text
    }

    /// Unwraps `\boxed{...}` when the inner payload is multi-word prose rather than a short math answer.
    public static func unwrapProseBoxedLatex(_ input: String) -> String {
        let marker = "\\boxed{"
        guard input.contains(marker) else { return input }

        var output = ""
        var index = input.startIndex
        while index < input.endIndex {
            if input[index...].hasPrefix(marker) {
                let contentStart = input.index(index, offsetBy: marker.count)
                var depth = 1
                var cursor = contentStart
                while cursor < input.endIndex && depth > 0 {
                    let ch = input[cursor]
                    if ch == "{" { depth += 1 }
                    else if ch == "}" { depth -= 1 }
                    if depth > 0 {
                        cursor = input.index(after: cursor)
                    }
                }
                if depth == 0 {
                    let inner = String(input[contentStart..<cursor])
                    let wordCount = inner.split(whereSeparator: { $0.isWhitespace }).count
                    let looksLikeProse = wordCount >= 5 && !inner.contains("\\frac") && !inner.contains("\\sqrt")
                    if looksLikeProse {
                        output.append(inner)
                    } else {
                        output.append(marker)
                        output.append(inner)
                        output.append("}")
                    }
                    index = input.index(after: cursor)
                    continue
                }
            }
            output.append(input[index])
            index = input.index(after: index)
        }
        return output
    }

    /// Strips `###` headings and decorative `**`/`*` emphasis outside fenced code blocks and backticks.
    public static func stripMarkdownProse(_ input: String) -> String {
        let lines = input.split(separator: "\n", omittingEmptySubsequences: false)
        var result: [String] = []
        result.reserveCapacity(lines.count)
        var inCodeFence = false

        for rawLine in lines {
            let line = String(rawLine)
            let trimmed = line.drop(while: { $0 == " " || $0 == "\t" })
            if trimmed.hasPrefix("```") {
                inCodeFence.toggle()
                result.append(line)
                continue
            }
            if inCodeFence {
                result.append(line)
                continue
            }

            var processed = line
            let leadingCount = processed.prefix(while: { $0 == " " || $0 == "\t" }).count
            let leading = String(processed.prefix(leadingCount))
            let rest = String(processed.dropFirst(leadingCount))

            // Strip leading #..###### heading markers followed by space
            let hashes = rest.prefix(while: { $0 == "#" }).count
            if hashes >= 1 && hashes <= 6 {
                let afterHashes = rest.dropFirst(hashes)
                if afterHashes.first == " " {
                    processed = leading + String(afterHashes.dropFirst())
                }
            }

            // Convert leading "* " bullet to "- "
            let currentLeading = processed.prefix(while: { $0 == " " || $0 == "\t" })
            let currentRest = processed.dropFirst(currentLeading.count)
            if currentRest.hasPrefix("* ") {
                processed = String(currentLeading) + "- " + String(currentRest.dropFirst(2))
            }

            result.append(stripAsteriskEmphasis(processed))
        }

        return result.joined(separator: "\n")
    }

    private static func stripAsteriskEmphasis(_ line: String) -> String {
        let chars = Array(line)
        var out = String()
        out.reserveCapacity(chars.count)
        var i = 0
        var inInlineCode = false

        while i < chars.count {
            let c = chars[i]
            if c == "`" {
                inInlineCode.toggle()
                out.append(c)
                i += 1
                continue
            }
            if !inInlineCode && c == "*" {
                if i + 1 < chars.count && chars[i + 1] == "*" {
                    i += 2
                    if i < chars.count && chars[i] == "*" {
                        i += 1
                    }
                    continue
                }
                let prevOK = i == 0 || !(chars[i - 1].isLetter || chars[i - 1].isNumber)
                let nextOK = i + 1 < chars.count && !chars[i + 1].isWhitespace && chars[i + 1] != "*"
                if prevOK && nextOK {
                    var endIdx: Int?
                    var j = i + 1
                    while j < chars.count {
                        if chars[j] == "`" { break }
                        if chars[j] == "*" {
                            endIdx = j
                            break
                        }
                        j += 1
                    }
                    if let closing = endIdx, closing > i + 1, !chars[closing - 1].isWhitespace {
                        for k in (i + 1)..<closing {
                            out.append(chars[k])
                        }
                        i = closing + 1
                        continue
                    }
                }
            }
            out.append(c)
            i += 1
        }
        return out
    }
}
