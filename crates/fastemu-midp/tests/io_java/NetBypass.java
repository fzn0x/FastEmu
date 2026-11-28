import fastemu.io.ConnectionInputStream;
import fastemu.io.ConnectionOutputStream;
import fastemu.io.HttpConnectionImpl;
import fastemu.io.HttpsConnectionImpl;
import fastemu.io.SecureConnectionImpl;
import fastemu.io.ServerSocketConnectionImpl;
import fastemu.io.SocketConnectionImpl;
import fastemu.io.UDPDatagramConnectionImpl;

/**
 * Makes the runtime's own connection classes with new, as a game could,
 * and uses them without Connector.open, which is where the network
 * policy and the limits are checked. The stubs in stubs/fastemu/io only
 * let javac compile this; the VM runs FastEmu's classes. Every line names
 * a call and what it did.
 */
public class NetBypass {
    static void failed(String call, Throwable e) {
        System.out.println(call + " -> " + e.getClass().getName() + ": " + e.getMessage());
    }

    public static void main(String[] args) {
        try {
            new SocketConnectionImpl().openInputStream();
            System.out.println("socket input -> returned");
        } catch (Throwable e) {
            failed("socket input", e);
        }
        try {
            new SocketConnectionImpl().openOutputStream();
            System.out.println("socket output -> returned");
        } catch (Throwable e) {
            failed("socket output", e);
        }
        try {
            new SecureConnectionImpl().openInputStream();
            System.out.println("secure input -> returned");
        } catch (Throwable e) {
            failed("secure input", e);
        }
        try {
            System.out.println("http code -> " + new HttpConnectionImpl().getResponseCode());
        } catch (Throwable e) {
            failed("http code", e);
        }
        try {
            new HttpConnectionImpl().openInputStream();
            System.out.println("http input -> returned");
        } catch (Throwable e) {
            failed("http input", e);
        }
        try {
            new HttpConnectionImpl().openOutputStream();
            System.out.println("http output -> returned");
        } catch (Throwable e) {
            failed("http output", e);
        }
        try {
            System.out.println("https code -> " + new HttpsConnectionImpl().getResponseCode());
        } catch (Throwable e) {
            failed("https code", e);
        }
        try {
            new ServerSocketConnectionImpl().acceptAndOpen();
            System.out.println("server accept -> returned");
        } catch (Throwable e) {
            failed("server accept", e);
        }
        try {
            System.out.println("datagram port -> " + new UDPDatagramConnectionImpl().getLocalPort());
        } catch (Throwable e) {
            failed("datagram port", e);
        }
        try {
            System.out.println("stream read -> " + new ConnectionInputStream().read());
        } catch (Throwable e) {
            failed("stream read", e);
        }
        try {
            new ConnectionOutputStream().write(1);
            System.out.println("stream write -> returned");
        } catch (Throwable e) {
            failed("stream write", e);
        }
        System.out.println("done");
    }
}
