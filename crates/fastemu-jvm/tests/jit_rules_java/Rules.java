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

    // A recursion with no backward branch that never ends in time: only
    // its calls count against the budget.
    static int tree(int n) {
        return n == 0 ? 1 : tree(n - 1) + tree(n - 1);
    }

    // The loop of `bomb`, with the native called from a callee that
    // compiled code calls directly.
    static void bombDeep() {
        for (int i = 0; ; i++) {
            sink = new int[1];
            maybeBoom(i);
        }
    }

    static void maybeBoom(int i) {
        if (i == 5000) {
            Boom.boom();
        }
    }

    // `collect`, with the collection two direct calls down: objects kept
    // in the caller's local and on its stack, garbage made in the callee,
    // and the weakly held array's handle left in a slot that becomes a
    // local of the callee it has not written when the collection runs.
    static int keepAcross(int n) {
        int[] mine = new int[] {n};
        Object[] keep = new Object[n];
        for (int i = 0; i < n; i++) {
            keep[i] = new int[] {i};
        }
        WeakReference weak = new WeakReference(new int[100]);
        int sum = held(keep, churnBelow(n)) + mine[0];
        return sum * 10 + (weak.get() == null ? 1 : 0);
    }

    static int churnBelow(int n) {
        int z = collectDown(3);
        int[] after = new int[] {z};
        for (int i = 0; i < n; i++) {
            sink = new int[16];
        }
        sink = null;
        return after[0];
    }

    static int collectDown(int d) {
        if (d == 0) {
            System.gc();
            return 0;
        }
        return collectDown(d - 1);
    }

    // Plain objects, one in a hundred kept. The allocation that passes
    // the heap's threshold asks for a collection, and the interpreter runs
    // it at the call of the empty `Object.<init>` right after, while the
    // object of the pass before is still in `last` and the new one on the
    // stack.
    static int emptyCalls(int n) {
        Object[] keep = new Object[n / 100 + 1];
        Object last = null;
        int kept = 0;
        for (int i = 0; i < n; i++) {
            Object o = new Object();
            if (i % 100 == 0) {
                keep[i / 100] = o;
                kept++;
            }
            last = o;
        }
        return kept + (last == null ? 0 : 1);
    }

    // Small methods that compiled code inlines into its callers once they
    // have run, two levels deep at most.
    static int inlineDepth;
    Rules inlineNext;

    static int inlinePlusOne(int n) {
        return n + 1;
    }

    static int inlineQuotient(int a, int b) {
        return a / b;
    }

    static int inlineQuotientPlus(int a, int b) {
        return inlineQuotient(a, b) + 1;
    }

    static int inlineAt(int[] a, int i) {
        return a[i];
    }

    // A virtual call, with one class of receivers.
    int inlineNextX() {
        return inlineNext.x;
    }

    // Each of these throws inside a method compiled code inlined: a null
    // field in a getter, an index past an array's end, and a division by
    // zero two levels down.
    static int inlineField(int k) {
        Rules ok = new Rules();
        ok.inlineNext = ok;
        Rules bad = new Rules();
        return ok.inlineNextX() + bad.inlineNextX() + k;
    }

    static int inlineIndex(int n, int i) {
        int[] a = new int[n];
        return inlineAt(a, 0) + inlineAt(a, i);
    }

    static int inlineDivide(int a, int b) {
        return inlineQuotientPlus(a, 1) + inlineQuotientPlus(a, b);
    }

    // A loop that never ends, of calls compiled code inlines, one of them
    // two levels down: only the calls and the loop's branch count against
    // the budget.
    static void inlineSpin() {
        int n = 0;
        while (true) {
            n = inlineQuotientPlus(n, 3) + inlinePlusOne(n);
        }
    }

    // A recursion whose every level first calls a method compiled code
    // inlines: at the frame limit, that call is the one that overflows.
    static int inlineRecurse(int n) {
        inlineDepth++;
        return inlinePlusOne(n) + inlineRecurse(n + 1);
    }

    static int inlineOverflow() {
        inlineDepth = 0;
        try {
            inlineRecurse(0);
        } catch (StackOverflowError e) {
            return inlineDepth;
        }
        return -1;
    }

    // Objects made through a constructor compiled code inlines, which
    // calls `Object.<init>` in turn: the collections the heap asks for run
    // at that call, as interpreted, with the frames the interpreter has.
    static final class InlineCell {
        final int value;
        final InlineCell link;

        InlineCell(int value, InlineCell link) {
            this.value = value;
            this.link = link;
        }
    }

    static int inlineCells(int n) {
        Object[] keep = new Object[n / 1000 + 1];
        InlineCell last = null;
        int sum = 0;
        for (int i = 0; i < n; i++) {
            InlineCell c = new InlineCell(i & 7, last);
            if (i % 1000 == 0) {
                keep[i / 1000] = c;
            }
            sum += c.value;
            last = (i & 15) == 0 ? null : c;
        }
        return sum + (last == null ? 0 : last.value);
    }

    // Strings, entries and elements that library leaves make, without a
    // native frame: a buffer's appends and toString, a table's new keys
    // and a vector's elements, one string in a hundred kept. The leaf that
    // passes the heap's threshold asks for a collection, which the check
    // right after it runs, with what the leaf made on the stack.
    static int leafChurn(int n) {
        java.util.Vector keep = new java.util.Vector();
        java.util.Hashtable table = new java.util.Hashtable();
        int sum = 0;
        for (int i = 0; i < n; i++) {
            StringBuffer b = new StringBuffer();
            String s = b.append("k").append(i % 5000).append('.').toString();
            if (i % 100 == 0) {
                keep.addElement(s);
            }
            table.put(s, s);
            sum += s.length() + Math.max(i & 7, 3) + table.size();
        }
        return sum + keep.size() * 7;
    }

    // Arrays made by a compiled callee for a caller that stays
    // interpreted: the allocation that passes the heap's threshold is the
    // callee's last act. The interpreter collects at the next allocation,
    // after the caller has put what the callee returned in `last`.
    static int[] gcReturnMake(int i) {
        return new int[] {i};
    }

    static int gcReturnLoop(int n) {
        Object[] keep = new Object[n / 100 + 1];
        int[] last = null;
        int sum = 0;
        for (int i = 0; i < n; i++) {
            int[] a = gcReturnMake(i);
            if (i % 100 == 0) {
                keep[i / 100] = a;
            }
            last = a;
            sum += (a[0] & 3) == 1 ? 1 : 0;
            sum += (a[0] & 7) == 2 ? 2 : 0;
            sum -= (a[0] & 15) == 3 ? 1 : 0;
        }
        return sum + (last == null ? 0 : 1) + keep.length;
    }
}

class Boom {
    static native void boom();
}
