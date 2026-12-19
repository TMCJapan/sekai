import { ref, type Ref } from "vue";
import { useRoute, useRouter } from "vue-router";
import { ApiError } from "./api";

export interface ToggleOptions<Result> {
  request: () => Promise<Result>;
  onSuccess: (result: Result) => void;
  errorMessage: () => string;
}

export interface FollowToggle {
  pending: Ref<boolean>;
  error: Ref<string | null>;
  toggle: <Result>(options: ToggleOptions<Result>) => Promise<void>;
  reset: () => void;
}

/**
 * Shared follow/star mutation state: blocks overlapping requests, ignores
 * superseded responses after a reload, and sends anonymous visitors to login.
 */
export function useFollowToggle(): FollowToggle {
  const route = useRoute();
  const router = useRouter();
  const pending = ref(false);
  const error = ref<string | null>(null);
  let generation = 0;

  function reset(): void {
    generation += 1;
    pending.value = false;
    error.value = null;
  }

  async function toggle<Result>({
    request,
    onSuccess,
    errorMessage,
  }: ToggleOptions<Result>): Promise<void> {
    if (pending.value) {
      return;
    }
    const current = generation;
    const returnPath = route.fullPath;
    pending.value = true;
    error.value = null;
    try {
      const result = await request();
      if (current !== generation) {
        return;
      }
      onSuccess(result);
    } catch (caught) {
      if (current !== generation) {
        return;
      }
      if (caught instanceof ApiError && caught.status === 401) {
        void router.push({
          name: "login",
          query: { next: returnPath },
        });
        return;
      }
      error.value = errorMessage();
    } finally {
      if (current === generation) {
        pending.value = false;
      }
    }
  }

  return { pending, error, toggle, reset };
}
