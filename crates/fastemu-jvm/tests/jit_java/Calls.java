// Calls from compiled code: static, virtual, interface and special ones,
// natives, empty and synchronized methods, exceptions that callees throw
// and catch, recursion, and a recursion that ends in StackOverflowError.
// Each method is called three times, so it runs before and after it
// compiles.
//
// Compiled code calls a compiled callee directly: recursion through
// static, private, final, special and virtual calls; a callee that
// compiles after its caller; three classes of receivers at one virtual
// site, which keeps two; callees that leave compiled code half way, at a
// null field, and finish in the interpreter; and callees that throw to
// their caller's handler.

public class Calls {
    interface Shape {
        int area();
    }

    static class Rect implements Shape {
        final int w;
        final int h;

        Rect(int w, int h) {
            this.w = w;
            this.h = h;
        }

        public int area() {
            return w * h;
        }

        int twice() {
            return 2 * area();
        }

        private int secret() {
            return w - h;
        }

        int open() {
            return secret();
        }
    }

    static class Square extends Rect {
        Square(int s) {
            super(s, s);
        }

        public int area() {
            return super.area() + 1;
        }
    }

    // Recursion through each kind of call compiled code can make directly.
    static class Node {
        final int depth;
        Node next;

        Node(int depth) {
            this.depth = depth;
        }

        private int privateDown(int n) {
            return n == 0 ? depth : 1 + privateDown(n - 1);
        }

        final int finalDown(int n) {
            return n == 0 ? depth : 2 + finalDown(n - 1);
        }

        int virtualDown(int n) {
            return n == 0 ? depth : 3 + virtualDown(n - 1);
        }

        int specialDown(int n) {
            return n <= 0 ? depth : 1 + specialDown(n - 2);
        }

        int sum() {
            return depth + (next == null ? 0 : next.sum());
        }

        // A null field half way through: compiled code leaves for the
        // interpreter, which throws, and the method's own handler takes
        // it.
        int nextDepth() {
            int mine = depth;
            try {
                return mine + next.depth;
            } catch (NullPointerException e) {
                return -mine;
            }
        }
    }

    static class Leaf extends Node {
        Leaf(int depth) {
            super(depth);
        }

        int virtualDown(int n) {
            return n == 0 ? -depth : 5 + virtualDown(n - 1);
        }

        // `super.specialDown` is an invokespecial, and it calls back into
        // this method through a virtual call.
        int specialDown(int n) {
            return 10 + super.specialDown(n + 1);
        }
    }

    static class Twig extends Node {
        Twig(int depth) {
            super(depth);
        }

        int virtualDown(int n) {
            return n == 0 ? depth * 7 : 11 + virtualDown(n - 1);
        }
    }

    static int kinds(int round) {
        Node node = new Node(round);
        Node leaf = new Leaf(round + 1);
        int s = node.privateDown(40 + round) + node.finalDown(30) + node.virtualDown(25);
        s += leaf.virtualDown(25) + leaf.specialDown(31) + leaf.finalDown(12);
        return s;
    }

    // Three classes of receivers at one site, which keeps two of them.
    static int zoo(int n) {
        Node[] all = new Node[n];
        for (int i = 0; i < n; i++) {
            switch (i % 3) {
                case 0:
                    all[i] = new Node(i);
                    break;
                case 1:
                    all[i] = new Leaf(i);
                    break;
                default:
                    all[i] = new Twig(i);
                    break;
            }
            if (i > 0) {
                all[i].next = all[i - 1];
            }
        }
        int s = 0;
        for (int i = 0; i < n; i++) {
            s += all[i].virtualDown(i % 4) * 3 + all[i].nextDepth();
        }
        return s + all[n - 1].sum();
    }

    // A callee that has no calls until the third round, so its caller
    // compiles before it does, and the caller's site gets its code later.
    static int late(int k) {
        return k * k + 1;
    }

    static int callsLate(int n) {
        int s = 0;
        for (int i = 0; i < n; i++) {
            s += late(i);
        }
        return s;
    }

    // A callee that throws to its caller's handler, through a virtual
    // call; and one that leaves its compiled code at a null field and
    // throws from the interpreter, which its caller catches.
    int risky(int k) {
        if (k % 4 == 3) {
            throw new IllegalArgumentException("risky " + k);
        }
        return k + count;
    }

    static int unboxed(Node n) {
        int d = n.depth;
        return d + n.next.depth;
    }

    int guarded(int k) {
        int s = 0;
        for (int i = 0; i < k; i++) {
            try {
                s += risky(i);
            } catch (IllegalArgumentException e) {
                s -= e.getMessage().length();
            }
            Node n = new Node(i);
            if ((i & 1) == 0) {
                n.next = new Node(i * 2);
            }
            try {
                s += unboxed(n);
            } catch (NullPointerException e) {
                s += 1000;
            }
        }
        return s;
    }

    int count;

    synchronized int bump(int by) {
        count += by;
        return count;
    }

    static synchronized long sync(long x) {
        return x * 3;
    }

    static int fib(int n) {
        return n < 2 ? n : fib(n - 1) + fib(n - 2);
    }

    static long wide(long a, double b, int c, long d) {
        return a + (long) b + c + d;
    }

    static void nothing() {
    }

    static int down(int n) {
        return n == 0 ? 0 : 1 + down(n - 1);
    }

    static int thrower(int k) {
        if (k % 3 == 0) {
            throw new IllegalStateException("k=" + k);
        }
        return k * 10;
    }

    static int catcher(int k) {
        try {
            return thrower(k);
        } catch (IllegalStateException e) {
            return -k;
        }
    }

    static int inner(int k) {
        try {
            return 100 / k;
        } catch (ArithmeticException e) {
            return -1;
        }
    }

    static int through(int k) {
        return 1 + thrower(k);
    }

    static String natives(int k) {
        StringBuffer b = new StringBuffer();
        b.append(Math.abs(-k)).append(',').append(Integer.toString(k, 16)).append(',');
        String s = "calls" + k;
        b.append(s.length()).append(',').append(s.indexOf('l')).append(',').append(s.charAt(2));
        return b.toString();
    }

    static int shapes(int n) {
        Shape[] all = new Shape[n];
        for (int i = 0; i < n; i++) {
            all[i] = (i & 1) == 0 ? new Rect(i, i + 1) : (Shape) new Square(i);
        }
        int sum = 0;
        for (int i = 0; i < n; i++) {
            sum += all[i].area();
            if (all[i] instanceof Rect) {
                sum += ((Rect) all[i]).twice() + ((Rect) all[i]).open();
            }
        }
        return sum;
    }

    public static void main(String[] args) {
        Calls c = new Calls();
        for (int round = 0; round < 3; round++) {
            System.out.println(fib(15 + round));
            System.out.println(wide(1L << 40, 2.5, round, -7));
            nothing();
            System.out.println(c.bump(round + 1) + " " + sync(round));
            System.out.println(down(1000 + round));
            for (int k = 0; k < 4; k++) {
                System.out.println(catcher(k) + " " + inner(k));
                try {
                    System.out.println(through(k));
                } catch (IllegalStateException e) {
                    System.out.println("caught " + e.getMessage());
                }
            }
            System.out.println(natives(round + 250));
            System.out.println(shapes(20 + round));
            System.out.println(kinds(round));
            System.out.println(zoo(30 + round));
            System.out.println(callsLate(round == 2 ? 50 : 0));
            System.out.println(c.guarded(12 + round));
            try {
                down(1 << 30);
                System.out.println("no overflow");
            } catch (StackOverflowError e) {
                System.out.println("overflow");
            }
        }
    }
}
