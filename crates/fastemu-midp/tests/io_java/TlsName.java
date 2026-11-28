import javax.microedition.io.Connector;
import javax.microedition.io.HttpConnection;

/**
 * Network policy Allow. Asks for the https link args[0] and prints the
 * response code, or what the request threw.
 */
public class TlsName {
    public static void main(String[] args) {
        try {
            HttpConnection c = (HttpConnection) Connector.open(args[0]);
            System.out.println("code " + c.getResponseCode());
        } catch (Exception e) {
            System.out.println(e.getClass().getName() + ": " + e.getMessage());
        }
        System.out.println("done");
    }
}
