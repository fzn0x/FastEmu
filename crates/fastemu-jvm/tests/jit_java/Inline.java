// Small methods that compiled code runs inside its callers: getters,
// setters and static leaves in hot loops, constructors, and leaves that
// call leaves in turn; the exceptions they throw there, a null field in a
// getter, an index past an array's end and a division by zero, which the
// caller's handlers take (HotSpot drops the messages of exceptions its
// compiled code throws often, so only their classes count); a virtual call over two classes, both inlined,
// and a third class loaded later, which goes on to the call; and a
// recursion that reaches the frame limit at a call that would inline.
// Each method is called three times, so it runs before and after it
// compiles.

public class Inline {
    static class InlinePoint {
        int px;
        int py;
        InlinePoint next;

        InlinePoint(int x, int y) {
            px = x;
            py = y;
        }

        final int inlineX() {
            return px;
        }

        final int inlineY() {
            return py;
        }

        // A virtual call, with one class of receivers.
        void inlineSetX(int v) {
            px = v;
        }

        // Two levels: a final method that calls final methods.
        final int inlineSum() {
            return inlineX() + inlineY();
        }

        // A null field inside the getter.
        int inlineNextX() {
            return next.px;
        }

        private int inlineTwice() {
            return 2 * px;
        }

        int inlineViaPrivate() {
            return inlineTwice() + 1;
        }
    }

    static class InlineShape {
        final int side;

        InlineShape(int side) {
            this.side = side;
        }

        int inlineArea() {
            return side * side;
        }
    }

    static class InlineCircle extends InlineShape {
        InlineCircle(int r) {
            super(r);
        }

        int inlineArea() {
            return 3 * side * side;
        }
    }

    // Made only in the last round, after the call site compiled.
    static class InlineStripe extends InlineShape {
        InlineStripe(int w) {
            super(w);
        }

        int inlineArea() {
            return side + 1;
        }
    }

    static int inlineCount;
    static int inlineDepth;

    static int inlineSquare(int x) {
        return x * x;
    }

    static long inlineMix(long a, long b) {
        return a * 31L + (b ^ (b >>> 7));
    }

    static float inlineHalf(float f) {
        return f * 0.5f;
    }

    static double inlineMid(double a, double b) {
        return a < b ? (a + b) / 2.0 : a - b;
    }

    static int inlineQuotient(int a, int b) {
        return a / b;
    }

    // Two levels of static leaves.
    static int inlineQuotientPlus(int a, int b) {
        return inlineQuotient(a, b) + 1;
    }

    static int inlineAt(int[] a, int i) {
        return a[i];
    }

    static void inlineTick() {
        inlineCount++;
    }

    static int inlinePlusOne(int n) {
        return n + 1;
    }

    static int points(int n) {
        InlinePoint p = new InlinePoint(1, 2);
        int s = 0;
        for (int i = 0; i < n; i++) {
            p.inlineSetX(i & 255);
            s += p.inlineX() * 3 + p.inlineY() + p.inlineSum() + p.inlineViaPrivate();
            inlineTick();
        }
        return s + inlineCount;
    }

    static long leaves(int n) {
        long l = 7;
        float f = 1.5f;
        double d = 0.25;
        int s = 0;
        for (int i = 0; i < n; i++) {
            s += inlineSquare(i & 1023) + inlineQuotientPlus(i, (i & 7) + 1);
            l = inlineMix(l, i);
            f = inlineHalf(f) + i;
            d = inlineMid(d, i * 0.5);
        }
        return s + l + (long) f + (long) d;
    }

    // Constructors, which call `Object.<init>` and their superclass's.
    static int built(int n) {
        InlinePoint last = null;
        int s = 0;
        for (int i = 0; i < n; i++) {
            InlinePoint p = new InlinePoint(i, i + 1);
            InlineShape c = new InlineCircle(i & 15);
            p.next = last;
            last = (i & 63) == 0 ? null : p;
            s += p.px - p.py + c.side;
        }
        return s;
    }

    static int nulls(int n) {
        InlinePoint a = new InlinePoint(1, 2);
        a.next = new InlinePoint(5, 6);
        InlinePoint b = new InlinePoint(3, 4);
        int s = 0;
        for (int i = 0; i < n; i++) {
            InlinePoint p = i % 5 == 4 ? b : a;
            try {
                s += p.inlineNextX();
            } catch (NullPointerException e) {
                s -= 100;
            }
        }
        return s;
    }

    static int indexes(int n) {
        int[] a = {1, 2, 3, 4};
        int s = 0;
        for (int i = 0; i < n; i++) {
            try {
                s += inlineAt(a, i & 7);
            } catch (ArrayIndexOutOfBoundsException e) {
                s += 3;
            }
        }
        return s;
    }

    static int divisions(int n) {
        int s = 0;
        for (int i = 0; i < n; i++) {
            try {
                s += inlineQuotientPlus(1000, i % 9 - 4);
            } catch (ArithmeticException e) {
                s += 7;
            }
        }
        return s;
    }

    static int shapes(int n, boolean third) {
        InlineShape[] all = new InlineShape[n];
        for (int i = 0; i < n; i++) {
            if (third && i % 3 == 2) {
                all[i] = new InlineStripe(i);
            } else {
                all[i] = (i & 1) == 0 ? new InlineShape(i) : new InlineCircle(i);
            }
        }
        int s = 0;
        for (int r = 0; r < 20; r++) {
            for (int i = 0; i < n; i++) {
                s += all[i].inlineArea();
            }
        }
        return s;
    }

    static int inlineDown(int n) {
        inlineDepth++;
        return inlinePlusOne(n) + inlineDown(n + 1);
    }

    static String overflow() {
        inlineDepth = 0;
        try {
            inlineDown(0);
            return "no overflow";
        } catch (StackOverflowError e) {
            return inlineDepth > 1000 ? "overflow" : "overflow too soon";
        }
    }

    public static void main(String[] args) {
        for (int round = 0; round < 3; round++) {
            System.out.println(points(5000 + round));
            System.out.println(leaves(5000 + round));
            System.out.println(built(5000 + round));
            System.out.println(nulls(3000 + round));
            System.out.println(indexes(3000 + round));
            System.out.println(divisions(3000 + round));
            System.out.println(shapes(600 + round, round == 2));
            System.out.println(overflow());
        }
    }
}
