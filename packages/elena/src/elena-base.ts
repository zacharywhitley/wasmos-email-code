import { Elena } from "@elenajs/core";

export type ElenaInstance = HTMLElement & {
    text: string;
    render(): unknown;
    connectedCallback(): void;
    disconnectedCallback(): void;
    requestUpdate(): void;
};

export type ElenaBase = new (...args: unknown[]) => ElenaInstance;

export const WidenedElena: ElenaBase = Elena(HTMLElement) as unknown as ElenaBase;
