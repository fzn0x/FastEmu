// Methods that `tests/jit_rules.rs` calls one at a time, interpreted and
// compiled, to check that compiled code keeps the machine's rules.

import java.lang.ref.WeakReference;

public class Rules {
    static Object sink;
    static int depth;
    int x;

    // A loop that never ends, and calls and allocates on every pass.
    static void spin() {
        int n = 0;
        while (true) {
            sink = new int[4];
            n = next(n);
        }
    }

    static int next(int n) {
        return n + 1;
    }

    // A loop that calls a native, which panics after a while.
    static void bomb() {
        for (int i = 0; ; i++) {
            sink = new int[1];
            if (i == 5000) {
                Boom.boom();
            }
        }
    }

    static int recurse(int n) {
        depth++;
        return 1 + recurse(n + 1);
    }

    // How deep the recursion went when the frames ran out.
    static int overflow() {
        depth = 0;
        try {
            recurse(0);
        } catch (StackOverflowError e) {
            return depth;
        }
        return -1;
    }

    static int deep(int n) {
        return n == 0 ? 0 : 1 + deep(n - 1);
    }

    // Each of these throws, from compiled code or from what it calls.
    static int field(Rules r) {
        return r.x;
    }

    static int index(int[] a, int i) {
        return a[i];
    }

    static Object cast(Object o) {
        return (String) o;
    }

    static int divide(int a, int b) {
        return a / b;
    }

    static int parse(String s) {
        return Integer.parseInt(s);
    }

    static void thrower() {
        throw new IllegalStateException("thrown");
    }

    static void through() {
        thrower();
    }

    static void store(Object[] a) {
        a[0] = new Object();
    }

    // Cells of `size` ints kept in a list until the heap is full: how
    // many there were.
    static int fill(int size) {
        Object[] head = null;
        int n = 0;
        try {
            while (true) {
                Object[] cell = new Object[2];
                cell[0] = head;
                cell[1] = new int[size];
                head = cell;
                n++;
            }
        } catch (OutOfMemoryError e) {
            head = null;
            return n;
        }
    }

    // Objects of kind `kind` kept in a list until the heap is full: how
    // many there were. Plain objects, buffers with their payload, arrays
    // of every primitive type, of a class and of arrays.
    static int fillWith(int kind) {
        Object[] head = null;
        int n = 0;
        try {
            while (true) {
                Object[] cell = new Object[2];
                cell[0] = head;
                switch (kind) {
                    case 0: cell[1] = new Rules(); break;
                    case 1: cell[1] = new StringBuffer(); break;
                    case 2: cell[1] = new boolean[3]; break;
                    case 3: cell[1] = new byte[3]; break;
                    case 4: cell[1] = new char[3]; break;
                    case 5: cell[1] = new short[3]; break;
                    case 6: cell[1] = new int[3]; break;
                    case 7: cell[1] = new long[3]; break;
                    case 8: cell[1] = new float[3]; break;
                    case 9: cell[1] = new double[3]; break;
                    case 10: cell[1] = new String[3]; break;
                    default: cell[1] = new Rules[3][]; break;
                }
                head = cell;
                n++;
            }
        } catch (OutOfMemoryError e) {
            head = null;
            return n;
        }
    }

    // A loop that allocates and drops most of what it makes, keeps one
    // array in a hundred, and one that only a weak reference holds: the
    // collections its allocations run free the rest.
    static int churn(int n) {
        Object[] keep = new Object[n / 100 + 1];
        WeakReference weak = new WeakReference(new int[100]);
        int sum = 0;
        for (int i = 0; i < n; i++) {
            int[] a = new int[] {i};
            Rules r = new Rules();
            r.x = i & 1;
            if (i % 100 == 0) {
                keep[i / 100] = a;
            }
            sum += r.x;
        }
        for (int k = 0; k < keep.length; k++) {
            if (keep[k] != null) {
                sum += ((int[]) keep[k])[0];
            }
        }
        return sum * 10 + (weak.get() == null ? 1 : 0);
    }

    // Objects kept in a local and on the stack while a callee collects,
    // and one that only a weak reference holds.
    static int collect(int n) {
        Object[] keep = new Object[n];
        for (int i = 0; i < n; i++) {
            keep[i] = new int[] {i};
        }
        WeakReference weak = new WeakReference(new int[100]);
        int sum = held(keep, gc());
        return sum * 10 + (weak.get() == null ? 1 : 0);
    }

    static int gc() {
        System.gc();
        return 0;
    }

    static int held(Object[] keep, int z) {
        int s = z;
        for (int i = 0; i < keep.length; i++) {
            s += ((int[]) keep[i])[0];
        }
        return s;
    }
}

class Boom {
    static native void boom();
}
