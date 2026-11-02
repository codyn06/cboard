import type { OperationEnvelope } from "@cboard/contracts";
import { useCallback, useRef, useState } from "react";
import type { ApiClient, OpResult } from "../lib/http.js";

export interface OperationState {
  phase: "idle" | "running" | "done";
  result: OpResult | null;
}

/**
 * Runs one operation at a time. The envelope is cut once per human action; `retry` resends that
 * same envelope (same operation id and idempotency key), so a retry after an unknown outcome
 * can never apply the action twice.
 */
export function useOperation(api: ApiClient, onSettled: (result: OpResult) => void) {
  const [state, setState] = useState<OperationState>({ phase: "idle", result: null });
  const pending = useRef<OperationEnvelope | null>(null);

  const send = useCallback(
    async (envelope: OperationEnvelope) => {
      pending.current = envelope;
      setState({ phase: "running", result: null });
      const result = await api.submit(envelope);
      // Only an unknown outcome keeps the envelope for a same-key retry.
      if (result.kind !== "transport_error") pending.current = null;
      setState({ phase: "done", result });
      onSettled(result);
      return result;
    },
    [api, onSettled],
  );

  const retry = useCallback(() => {
    const envelope = pending.current;
    return envelope ? send(envelope) : Promise.resolve(null);
  }, [send]);

  return { state, run: send, retry, canRetry: state.result?.kind === "transport_error" };
}
