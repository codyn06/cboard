import { z } from "zod";

export const Mode = z.enum(["read", "edit"]);
export type Mode = z.infer<typeof Mode>;
export const Surface = z.enum(["human", "ai"]);
export type Surface = z.infer<typeof Surface>;
export const AuthorKind = z.enum(["human", "agent"]);
export type AuthorKind = z.infer<typeof AuthorKind>;
