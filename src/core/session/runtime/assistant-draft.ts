import type { LlmStreamEvent, LlmTextBlock, LlmThinkingBlock } from "../../../protocol/llm.ts";

type DraftBlock = LlmTextBlock | LlmThinkingBlock;

export class AssistantDraft {
    private readonly blocks = new Map<number, DraftBlock>();

    observe(event: LlmStreamEvent): void {
        switch (event.type) {
            case "text.delta": {
                const block = this.blocks.get(event.index);
                const previous = block?.type === "text" ? block.text : "";
                this.blocks.set(event.index, { type: "text", text: previous + event.delta });
                break;
            }
            case "thinking.delta": {
                const block = this.blocks.get(event.index);
                const previous = block?.type === "thinking" ? block.thinking : "";
                this.blocks.set(event.index, { type: "thinking", thinking: previous + event.delta });
                break;
            }
            case "text.end":
                this.blocks.set(event.index, { type: "text", text: event.text });
                break;
            case "thinking.end":
                this.blocks.set(event.index, { type: "thinking", thinking: event.text });
                break;
        }
    }

    content(): DraftBlock[] {
        return [...this.blocks.entries()]
            .sort(([left], [right]) => left - right)
            .map(([, block]) => block)
            .filter((block) => block.type === "text" ? block.text.trim() : block.thinking.trim());
    }
}
